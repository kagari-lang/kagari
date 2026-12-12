mod receiver_state;

use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{CompactProgram, CompactTarget},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    exec_types::{
        PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    updates::limits::UpdateError,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    native::binding::{
        Managed, NativeBindings, NativeFault, NativeFn, NativeLinkFault, NativeRef, ReferenceType,
        Script, typed,
    },
    vm::{Argument, Limits, SharedProgram, Value, Vm, native::NativeCtx, tests::function},
};

use super::rooted;

const URI: &str = "compact-kernel-native-defaults.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-defaults.kgr");

struct Reading;

impl ReferenceType for Reading {
    fn ty() -> Ty {
        let file = SourceFile::new(URI, "");
        let owner = file.module_identity().child("implementer").unwrap();
        Ty::structure(NominalTy {
            declaration: DefinitionId::root(owner)
                .unwrap()
                .child(DefinitionKind::Struct, "Reading", 0)
                .unwrap(),
            arguments: vec![Ty::builtin(BuiltinType::I32)],
            associated_types: Default::default(),
        })
    }
}

type Adjust = Script<(i32,), i32>;
type Input<'call> = (
    NativeRef<'call, Managed<Reading>>,
    i32,
    NativeRef<'call, Adjust>,
);

struct Read;

impl NativeFn for Read {
    type Args = (Managed<Reading>, i32, Adjust);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (_, value, adjust): Input<'call>,
    ) -> Result<i32, NativeFault> {
        let adjusted = cx
            .call_script(&adjust, &[Argument::Scalar(value as u64)])
            .map_err(|error| NativeFault::from(error.fault))?;
        let Value::Scalar(bits) = adjusted else {
            panic!("expected i32")
        };
        Ok(bits as i32 + 10)
    }
}

fn compile(source: &str, cancel: &CancellationToken) -> (CompactProgram, NativeDeclaration) {
    let file = Arc::new(SourceFile::new(URI, source));
    let root = file.id();
    let owner = file.module_identity().child("provider").unwrap();
    let authored = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Readout", 0)
        .unwrap()
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap();
    let signature = checked_native_signature(
        snapshot.module_by_identity(&owner).unwrap(),
        &authored,
        cancel,
    )
    .unwrap()
    .signature;
    let authorized = NativeDeclaration {
        declaration: authored.clone(),
        function: FnDecl {
            signature,
            implementation: CallableImplementation::Native(authored),
            host_policy: None,
            method_policy: Default::default(),
        },
        callable_requirements: vec![],
        concrete_result: None,
    };
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![authorized.clone()],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    let draft = wire::decode(&wire::encode(&draft, cancel).unwrap(), cancel).unwrap();
    (draft, authorized)
}

#[test]
fn inherited_native_default_uses_the_authored_provider_at_the_exact_foreign_placement() {
    let cancel = CancellationToken::default();
    let (draft, authorized) = compile(SOURCE, &cancel);
    let file = SourceFile::new(URI, "");
    let implementer = file.module_identity().child("implementer").unwrap();
    let placement = DefinitionId::root(implementer)
        .unwrap()
        .child(DefinitionKind::Impl, "", 0)
        .unwrap()
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    let owner = draft
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["implementer"]))
        .unwrap();
    let [table] = owner.vtables.as_slice() else {
        panic!("exactly one boxed application")
    };
    let [CompactTarget::Native(slot)] = table.targets.as_slice() else {
        panic!("expected a Native vtable slot")
    };
    let import = owner.native_imports[usize::from(*slot)].clone();
    assert_eq!(import.instance.declaration, placement);
    assert_eq!(
        import.instance.declaration.parent(),
        table.application.key.authored()
    );
    assert_eq!(import.binding, authorized.declaration);
    assert_eq!(import.instance.arguments, [Ty::builtin(BuiltinType::I32)]);

    let mut placement_only = authorized.clone();
    placement_only.declaration = placement.clone();
    let mut wrong_binding = authorized.clone();
    wrong_binding.function.implementation = CallableImplementation::Native(placement.clone());
    for (declaration, source) in [
        (placement_only, NativeLinkFault::Missing),
        (wrong_binding, NativeLinkFault::Mismatch),
    ] {
        let mut bindings = NativeBindings::default();
        bindings
            .bind_operation(declaration, typed::<Read>())
            .unwrap();
        assert_eq!(
            StagedProgram::link_with_bindings(
                VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap(),
                Bindings {
                    native: Some(Arc::new(bindings)),
                    ..Bindings::default()
                },
                &cancel
            )
            .unwrap_err(),
            LinkError::NativeImport {
                declaration: placement.clone(),
                source,
            },
        );
    }

    let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let [make, direct, bind, invoke] =
        ["make", "direct", "bind", "invoke"].map(|name| function(&verified, name).1);
    let mut bindings = NativeBindings::default();
    bindings
        .bind_operation(authorized, typed::<Read>())
        .unwrap();
    let staged = StagedProgram::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Bindings::default()
        },
        &cancel,
    )
    .unwrap();
    let [make, direct, bind, invoke] =
        [make, direct, bind, invoke].map(|id| staged.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(staged));
    let mut vm = Vm::actor(shared.clone(), Limits::default());
    let boxed = rooted(vm.run_named(&make, &[], &cancel).unwrap());
    let bound = rooted(
        vm.run_named(&bind, &[Argument::Ref(&boxed)], &cancel)
            .unwrap(),
    );
    let args = [Argument::Ref(&bound), Argument::Scalar(7)];
    assert!(matches!(
        vm.run_named(&invoke, &args, &cancel),
        Ok(Value::Scalar(24))
    ));
    assert!(matches!(
        vm.run_named(&direct, &[Argument::Scalar(7)], &cancel),
        Ok(Value::Scalar(24))
    ));

    // A vtable admission in the impl owner cannot cover a historical direct
    // call from a different importer, even though both imports target Read.
    let (no_direct, _) = compile(
        &SOURCE.replace("Reading { seed: 0 }.read(value, |n: i32| tune(n))", "value"),
        &cancel,
    );
    assert!(
        no_direct.modules[no_direct.root.index()]
            .native_imports
            .is_empty()
    );
    assert!(
        no_direct
            .modules
            .iter()
            .any(|module| module.native_imports.contains(&import))
    );
    assert_eq!(
        shared.prepare(&cancel, |_| Ok(no_direct)).unwrap_err(),
        LinkError::RetainedDemand(UpdateError::InvalidEvidence),
    );
    assert_eq!(shared.snapshot().epoch(), 0);

    let candidate = shared
        .prepare(&cancel, |_| {
            let (draft, _) = compile(&SOURCE.replace("value * 2", "value * 3"), &cancel);
            Ok(draft)
        })
        .unwrap();
    shared.publish(candidate).unwrap();
    assert!(matches!(
        vm.run_named(&invoke, &args, &cancel),
        Ok(Value::Scalar(31))
    ));
}

#[test]
fn inherited_native_placement_requires_its_origin_and_exact_declaration() {
    let cancel = CancellationToken::default();
    let (draft, _) = compile(SOURCE, &cancel);
    let owner = draft
        .modules
        .iter()
        .position(|module| module.identity.path_eq(&["implementer"]))
        .unwrap();
    let mut wrong_signature = draft.clone();
    wrong_signature.modules[owner].contract.native_declarations[0]
        .function
        .signature
        .params[1]
        .ty = Ty::builtin(BuiltinType::U32);
    assert_eq!(
        VerifiedCompactProgram::new(wrong_signature, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("linked type proofs"),
    );

    let mut missing = draft.clone();
    missing.modules[owner].contract.native_declarations.clear();
    assert_eq!(
        VerifiedCompactProgram::new(missing, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native import has no visible declaration"),
    );

    let mut override_without_origin = draft;
    let contract = &mut override_without_origin.modules[owner].contract;
    let table = contract
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some(table),
            _ => None,
        })
        .unwrap();
    assert_eq!(table.method_origins.len(), 1);
    table.method_origins.clear();
    // A plausible override cannot take over the authored provider's binding.
    let native = &contract.native_declarations[0];
    contract.named_declarations.push(NamedDeclaration {
        declaration: native.declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(native.function.clone()),
    });
    assert_eq!(
        VerifiedCompactProgram::new(override_without_origin, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native trait default binding has no authenticated placement"),
    );
}
