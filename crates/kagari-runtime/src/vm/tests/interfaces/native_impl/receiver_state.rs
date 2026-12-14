//! Source-free Native receiver dispatch and collection of returned snapshots.

use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{NominalTy, Ty, TyKind},
};

use crate::{
    code::{Bindings, StagedProgram},
    native::binding::{
        Managed, ManagedOutput, NativeBindings, NativeFault, NativeFn, NativeRef, ReferenceType,
        typed,
    },
    vm::{Argument, RuntimeLimits, Value, Vm, native::NativeCtx, tests::function},
};

use super::rooted;

const URI: &str = "receiver-snapshot-client.kgr";
const CLIENT: &str =
    include_str!("../../../../../tests/fixtures/providers/receiver-snapshot-client.kgr");
const PROVIDER: &str =
    include_str!("../../../../../tests/fixtures/providers/receiver-snapshot.kgr");

struct Sample;

impl ReferenceType for Sample {
    fn ty() -> Ty {
        Ty::structure(named(
            ModuleIdentity::single_file(URI),
            DefinitionKind::Struct,
            "Sample",
        ))
    }
}

struct Payload;

impl ReferenceType for Payload {
    fn ty() -> Ty {
        Ty::new(TyKind::Trait(named(
            provider(),
            DefinitionKind::Trait,
            "Payload",
        )))
    }
}

struct Snapshot;

impl NativeFn for Snapshot {
    type Args = (Managed<Sample>,);
    type Output = ManagedOutput<Payload>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (receiver,): (NativeRef<'call, Managed<Sample>>,),
    ) -> Result<Self::Output, NativeFault> {
        let receiver = cx.root_argument(&receiver)?;
        let result = cx
            .call_selected(0, &[Argument::Ref(&receiver)])
            .map_err(|error| NativeFault::Execution(Arc::new(error)))?;
        let Value::Ref(copy) = result else {
            return Err(NativeFault::Failed(
                "snapshot must return its checked interface",
            ));
        };
        ManagedOutput::new(copy).ok_or(NativeFault::Failed("snapshot interface type mismatch"))
    }
}

fn provider() -> ModuleIdentity {
    ModuleIdentity::new("example", ["snapshots"]).unwrap()
}

fn named(owner: ModuleIdentity, kind: DefinitionKind, name: &str) -> NominalTy {
    NominalTy {
        declaration: DefinitionId::root(owner)
            .unwrap()
            .child(kind, name, 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    }
}

fn compile(cancel: &CancellationToken) -> (VerifiedCompactProgram, NativeDeclaration) {
    let owner = provider();
    let client = ModuleIdentity::single_file(URI);
    let dependencies = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("example".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let files = [
        ("snapshots.kgr", owner.clone(), PROVIDER),
        (URI, client.clone(), CLIENT),
    ]
    .into_iter()
    .map(|(uri, module, text)| CapturedSource {
        key: uri.into(),
        display_name: uri.into(),
        module,
        text: text.into(),
    })
    .collect();
    let source = SourceDatabase::default()
        .replace_captured(files, dependencies, cancel)
        .unwrap();
    let root = source.module(&client).unwrap().id();
    let checked = SemanticDb::default().snapshot(source, cancel).unwrap();
    let interface = named(owner.clone(), DefinitionKind::Trait, "Snapshot");
    let declaration = DefinitionId::root(client.clone())
        .unwrap()
        .child(DefinitionKind::Function, "capture", 0)
        .unwrap();
    let signature = checked_native_signature(
        checked.module_by_identity(&client).unwrap(),
        &declaration,
        cancel,
    )
    .unwrap()
    .signature;
    let copy = interface
        .declaration
        .child(DefinitionKind::Method, "copy", 0)
        .unwrap();
    let contract = NativeDeclaration {
        declaration: declaration.clone(),
        callable_requirements: vec![NativeCallableRequirement {
            receiver: signature.params[0].ty.clone(),
            interface,
            member: copy,
            arguments: vec![],
        }],
        function: FnDecl {
            signature,
            implementation: CallableImplementation::Native(declaration),
            method_policy: Default::default(),
            host_policy: None,
        },
        concrete_result: None,
    };
    let evidence = ExecutableModule {
        identity: client.clone(),
        native_declarations: vec![contract.clone()],
        native_storage: vec![],
        host_fields: vec![],
        host_schemas: vec![],
    };
    let checked = checked.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&client, &evidence)],
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    let verified = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let bytes = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (program, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    (program, contract)
}

#[test]
fn concrete_native_callbacks_do_not_cache_per_receiver_state() {
    let cancel = CancellationToken::default();
    let (product, contract) = compile(&cancel);
    let program = product.program();
    let [import] = program.modules[program.root.index()]
        .native_imports
        .as_slice()
    else {
        panic!("expected only the concrete capture import");
    };
    assert_eq!(import.binding, contract.declaration);
    let [selected] = import.callables.as_slice() else {
        panic!("expected one checked Native receiver operation");
    };
    assert_eq!(selected.requirement, contract.callable_requirements[0]);
    assert_eq!(selected.requirement.receiver, Sample::ty());
    assert_eq!(selected.signature.result, Payload::ty());
    assert_eq!(selected.implementation, CallableImplementation::Script);
    assert!(selected.structurally_valid());

    let entries = ["make", "snapshot", "read"].map(|name| function(&product, name).1);
    let mut native = NativeBindings::default();
    native
        .bind_operation(contract, typed::<Snapshot>())
        .unwrap();
    let image = StagedProgram::link_with_bindings(
        product,
        Bindings {
            native: Some(Arc::new(native)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let [make, snapshot, read] = entries.map(|id| image.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(
        image.image.clone(),
        RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        },
    );
    let receiver = rooted(vm.run_named(&make, &[], &cancel).unwrap());
    let receiver_slot = vm.heap.root_slot(receiver.root()).unwrap();
    let receiver_bytes = vm.heap.live_bytes();
    let mut previous_growth = None;
    for expected in 3..=5 {
        let copy = rooted(
            vm.run_named(&snapshot, &[Argument::Ref(&receiver)], &cancel)
                .unwrap(),
        );
        let copy_slot = vm.heap.root_slot(copy.root()).unwrap();
        assert!(
            matches!(vm.run_named(&read, &[Argument::Ref(&copy)], &cancel), Ok(Value::Scalar(value)) if value == expected)
        );
        let growth = vm.heap.live_bytes() - receiver_bytes;
        assert!(growth > 0);
        if expected > 3
            && let Some(previous) = previous_growth.replace(growth)
        {
            assert_eq!(growth, previous, "warm dispatch allocation growth changed");
        }
        drop(copy);
        // SAFETY: both keys remained live through the checked leases until the
        // copy was dropped. No intervening operation could collect it.
        unsafe {
            vm.heap.collect_with_weak(&[], |marked| {
                assert!(marked.is_marked(receiver_slot));
                assert!(
                    !marked.is_marked(copy_slot),
                    "cached receiver snapshot held a root"
                );
            })
        }
        .unwrap();
        assert_eq!(vm.heap.live_bytes(), receiver_bytes);
    }
    drop(receiver);
    // SAFETY: the receiver was marked in the preceding sweep and the actor is idle.
    unsafe {
        vm.heap
            .collect_with_weak(&[], |marked| assert!(!marked.is_marked(receiver_slot)))
    }
    .unwrap();
    assert_eq!(vm.heap.live_bytes(), 0);
}
