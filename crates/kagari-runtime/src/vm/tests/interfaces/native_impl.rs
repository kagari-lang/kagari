mod receiver_state;

use std::{assert_matches, slice, sync::Arc};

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
    source::{admission::CheckedCompilation, program::lower_program},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        Bindings, Published,
        tests::{patch, with_operands},
    },
    native::binding::{
        Managed, NativeBindings, NativeFault, NativeFn, NativeRef, ReferenceType, Script, typed,
    },
    vm::{Argument, RuntimeLimits, SharedProgram, Value, Vm, native::NativeCtx, tests::function},
};

use super::rooted;

const URI: &str = "compact-kernel-native-impl.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-impl.kgr");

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
    let owner = file.module_identity().child("implementer").unwrap();
    let authored = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Impl, "", 0)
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
    let mir = lower_program(&input, &Default::default()).unwrap();
    let draft = compact_emit::emit(&mir, cancel).unwrap();
    let draft = wire::decode(&wire::encode(&draft, cancel).unwrap(), cancel).unwrap();
    (draft, authorized)
}

#[test]
fn concrete_native_impl_uses_the_same_binding_for_foreign_direct_and_vtable_calls() {
    let cancel = CancellationToken::default();
    let (draft, authorized) = compile(SOURCE, &cancel);

    let owner = draft
        .modules
        .iter()
        .find(|module| module.identity.path_eq(&["implementer"]))
        .unwrap();
    let [table] = owner.vtables.as_slice() else {
        panic!("exactly one boxed application")
    };
    let table = table.definition().unwrap();
    let [CompactTarget::Native(slot)] = table.targets.as_slice() else {
        panic!("expected a Native vtable slot")
    };
    assert_eq!(draft.modules[slot.owner.index()].identity, owner.identity);
    let import = owner.native_imports[slot.index as usize].clone();
    assert_eq!(import.instance.declaration, authorized.declaration);
    assert_eq!(table.receiver, Reading::ty());
    assert!(import.instance.arguments.is_empty());

    assert_eq!(import.signature.params[0], Reading::ty());
    assert_eq!(
        draft.modules[draft.root.index()].native_imports.as_slice(),
        slice::from_ref(&import),
    );

    let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let [make, direct, bind, invoke] =
        ["make", "direct", "bind", "invoke"].map(|name| function(&verified, name).1);
    let mut bindings = NativeBindings::default();
    bindings
        .bind_operation(authorized, typed::<Read>())
        .unwrap();
    let staged = Published::link_with_bindings(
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
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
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

    // Eliminating the direct site omits only that importer's operand.
    // Its installed binding must still be available when the call returns.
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
    let importer = no_direct.modules[no_direct.root.index()].identity.clone();
    let base = shared.committed();
    let omitted = patch::prepare(&base, &with_operands(&base, no_direct), &cancel).unwrap();
    assert!(
        omitted
            .next
            .directory()
            .unwrap()
            .has_import(&importer, &import.instance)
    );
    shared.publish(omitted).unwrap();
    let omitted = shared.committed();
    assert!(matches!(
        vm.run_named(&direct, &[Argument::Scalar(7)], &cancel),
        Ok(Value::Scalar(7))
    ));
    let (draft, _) = compile(&SOURCE.replace("value * 2", "value * 3"), &cancel);
    let candidate = patch::prepare(&omitted, &with_operands(&omitted, draft), &cancel).unwrap();
    shared.publish(candidate).unwrap();
    assert!(matches!(
        vm.run_named(&direct, &[Argument::Scalar(7)], &cancel),
        Ok(Value::Scalar(31))
    ));
    assert!(matches!(
        vm.run_named(&invoke, &args, &cancel),
        Ok(Value::Scalar(31))
    ));
}

#[test]
fn concrete_native_impl_requires_its_exact_declaration() {
    let cancel = CancellationToken::default();
    let (draft, _) = compile(SOURCE, &cancel);
    let owner = draft
        .modules
        .iter()
        .position(|module| module.identity.path_eq(&["implementer"]))
        .unwrap();
    let mut wrong_signature = draft.clone();
    wrong_signature.modules[owner].native_imports[0]
        .signature
        .params[1] = Ty::builtin(BuiltinType::U32);
    assert_matches!(
        VerifiedCompactProgram::new(wrong_signature, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "interface implementation signature",
            ..
        },
    );

    let mut missing = draft;
    missing.modules[owner].native_imports.clear();
    assert_matches!(
        VerifiedCompactProgram::new(missing, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "ordinary native call import",
            ..
        },
    );
}
