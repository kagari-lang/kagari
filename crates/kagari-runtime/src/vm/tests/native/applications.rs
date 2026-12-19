use std::{marker::PhantomData, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{
        CompactProgram,
        contract::{Native, Row},
    },
    verify::VerifiedCompactProgram,
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    heap::storage::native::{NativeEdges, NativePayload},
    native::binding::{
        Managed, ManagedOutput, NativeBindings, NativeFault, NativeFn, NativeLinkFault, NativeRef,
        ReferenceType, storage::StorageType, typed,
    },
    native::managed::{ExactTarget, NativeIdentity},
    vm::{Argument, Fault, RuntimeLimits, Value, Vm, native::NativeCtx},
};

use super::{compile_with, declaration, function, native_import, param};

const URI: &str = "compact-kernel-native-applications.kgr";
const SOURCE: &str =
    include_str!("../../../../tests/fixtures/compact-kernel-native-applications.kgr");

fn owner() -> ModuleIdentity {
    SourceFile::new(URI, "").module_identity().clone()
}

fn nominal(owner: &ModuleIdentity, kind: DefinitionKind, name: &str) -> NominalTy {
    NominalTy {
        declaration: DefinitionId::root(owner.clone())
            .unwrap()
            .child(kind, name, 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    }
}

struct Input;

impl ReferenceType for Input {
    fn ty() -> Ty {
        Ty::structure(nominal(&owner(), DefinitionKind::Struct, "Input"))
    }
}

struct Apply<T>(PhantomData<T>);

impl<T: ReferenceType> NativeFn for Apply<T> {
    type Args = (Managed<T>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (input,): (NativeRef<'call, Managed<T>>,),
    ) -> Result<i32, NativeFault> {
        let input = cx.root_argument(&input)?;
        match cx.call_selected(0, &[Argument::Ref(&input)]) {
            Ok(Value::Scalar(bits)) => Ok(bits as i32),
            Ok(_) => panic!("expected the selected scalar result"),
            Err(error) => Err(error.fault.into()),
        }
    }
}

struct AsReadout;

impl NativeFn for AsReadout {
    type Args = (Managed<Input>,);
    type Output = ManagedOutput<Input>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (input,): (NativeRef<'call, Managed<Input>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.return_reference(&input)
    }
}

struct Meter(i32);

impl ReferenceType for Meter {
    fn ty() -> Ty {
        Ty::native_object(nominal(&owner(), DefinitionKind::NativeType, "Meter"))
    }
}

impl NativeIdentity for Meter {
    type Origin = ExactTarget;
    const NAME: &'static str = "Meter";

    fn exact_type() -> Option<Ty> {
        Some(Self::ty())
    }
}

impl StorageType for Meter {}

// SAFETY: the payload contains only an integer.
unsafe impl NativePayload for Meter {
    const EDGES: Option<NativeEdges<Self>> = None;
}

struct NewMeter;

impl NativeFn for NewMeter {
    type Args = (i32,);
    type Output = ManagedOutput<Meter>;

    fn call(cx: &mut NativeCtx<'_, '_>, (value,): Self::Args) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Meter(value))
    }
}

struct Add;

impl NativeFn for Add {
    type Args = (Managed<Meter>, i32);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (meter, value): (NativeRef<'call, Managed<Meter>>, i32),
    ) -> Result<i32, NativeFault> {
        let meter = cx.borrow_mut(&meter)?;
        meter.0 = meter.0.checked_add(value).ok_or(Fault::Overflow)?;
        Ok(meter.0)
    }
}

struct MeterStep;

impl NativeFn for MeterStep {
    type Args = (Managed<Meter>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (meter,): (NativeRef<'call, Managed<Meter>>,),
    ) -> Result<i32, NativeFault> {
        Ok(cx.borrow_mut(&meter)?.0 + 100)
    }
}

fn provider(owner: ModuleIdentity) -> ExecutableModule {
    let input = Input::ty();
    let int = Ty::builtin(BuiltinType::I32);
    let meter = Meter::ty();
    let transform = nominal(&owner, DefinitionKind::Trait, "Transform");
    let step = transform
        .declaration
        .child(DefinitionKind::Method, "step", 0)
        .unwrap();
    let callback = |name, receiver: Ty| {
        let mut apply = declaration(
            native_import(&owner, name, vec![], int.clone()),
            vec![param("value", receiver.clone())],
        );
        apply.callable_requirements = vec![NativeCallableRequirement {
            receiver,
            interface: transform.clone(),
            member: step.clone(),
            arguments: vec![],
        }];
        apply
    };
    let apply = callback("apply", input.clone());
    let apply_meter = callback("apply_meter", meter.clone());
    let mut upcast = declaration(
        native_import(&owner, "upcast", vec![], Ty::interface(transform)),
        vec![param("value", input.clone())],
    );
    upcast.concrete_result = Some(input);
    let create = declaration(
        native_import(&owner, "meter", vec![], meter.clone()),
        vec![param("value", int.clone())],
    );
    let add = declaration(
        native_import(&owner, "add", vec![], int.clone()),
        vec![param("meter", meter), param("value", int)],
    );
    let mut step = native_import(&owner, "step", vec![], Ty::builtin(BuiltinType::I32));
    step.instance.declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Impl, "", 1)
        .unwrap()
        .child(DefinitionKind::Method, "step", 0)
        .unwrap();
    let step = declaration(step, vec![param("self", Meter::ty())]);
    let storage = TypeDeclaration {
        declaration: nominal(&owner, DefinitionKind::NativeType, "Meter").declaration,
        definition: TypeDef {
            name: "Meter".into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    ExecutableModule {
        identity: owner,
        native_declarations: vec![apply, apply_meter, upcast, create, add, step],
        native_storage: vec![storage],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn bindings(provider: &ExecutableModule, with_step: bool, trusted: &CompactProgram) -> Bindings {
    let expected = |name, receiver| {
        let [target] = apply_import(trusted, name).callbacks.as_slice() else {
            panic!("expected one callback")
        };
        vec![(
            trusted.target(*target).unwrap(),
            Signature {
                params: vec![receiver],
                result: Ty::builtin(BuiltinType::I32),
            },
        )]
    };
    let authorized = |name| {
        provider
            .native_declarations
            .iter()
            .find(|item| item.declaration.name() == Some(name))
            .unwrap()
            .clone()
    };
    let mut bindings = NativeBindings::default();
    bindings
        .bind_storage::<Meter>(&provider.native_storage[0])
        .unwrap();
    bindings
        .bind_operation(
            authorized("apply"),
            typed::<Apply<Input>>().with_callbacks(expected("apply", Input::ty())),
        )
        .unwrap();
    bindings
        .bind_operation(
            authorized("apply_meter"),
            typed::<Apply<Meter>>().with_callbacks(expected("apply_meter", Meter::ty())),
        )
        .unwrap();
    bindings
        .bind_operation(authorized("upcast"), typed::<AsReadout>())
        .unwrap();
    bindings
        .bind_operation(authorized("meter"), typed::<NewMeter>())
        .unwrap();
    bindings
        .bind_operation(authorized("add"), typed::<Add>())
        .unwrap();
    if with_step {
        bindings
            .bind_operation(authorized("step"), typed::<MeterStep>())
            .unwrap();
    }
    Bindings {
        native: Some(Arc::new(bindings)),
        ..Bindings::default()
    }
}

#[test]
fn checked_native_calls_resolve_callback_result_adapter_and_inline_payload() {
    let cancel = CancellationToken::default();
    let program = compile_with(URI, SOURCE, provider, &cancel);
    let authorized = provider(owner());
    let missing = bindings(&authorized, false, &program);
    let complete = bindings(&authorized, true, &program);
    let verifier = || VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert!(matches!(
        StagedProgram::link_with_bindings(verifier(), missing, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
            if declaration.name() == Some("step")
    ));
    // L3: both rows implement Transform, but the installed supplier returns Input.
    let mut wrong = program.clone();
    let root = &mut wrong.modules[program.root.index()];
    let adapter = root
        .native_imports
        .iter_mut()
        .find(|import| import.instance.declaration.name() == Some("upcast"))
        .unwrap();
    let other = root
        .vtables
        .iter()
        .position(|row| {
            row.definition().is_some_and(|table| {
                table.receiver == Meter::ty()
                    && Ty::interface(table.view.clone()) == adapter.signature.result
            })
        })
        .unwrap();
    adapter.result_adapter = Some(Row::new(program.root, other));
    let wrong = VerifiedCompactProgram::new(wrong, &cancel).unwrap();
    assert!(matches!(
        StagedProgram::link_with_bindings(wrong, Bindings { native: complete.native.clone(), ..Bindings::default() }, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch })
            if declaration.name() == Some("upcast")
    ));
    let verified = verifier();
    let [run, update, select] =
        ["run", "update", "select_native"].map(|name| function(&verified, name).1);
    let linked = StagedProgram::link_with_bindings(verified, complete, &cancel).unwrap();
    let [run, update, select] = [run, update, select].map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run_named(&run, &[Argument::Scalar(20)], &cancel),
        Ok(Value::Scalar(42))
    ));
    assert!(matches!(
        vm.run_named(&update, &[Argument::Scalar(40)], &cancel),
        Ok(Value::Scalar(453))
    ));
    assert!(matches!(
        vm.run_named(&select, &[Argument::Scalar(7)], &cancel),
        Ok(Value::Scalar(107))
    ));
}

fn apply_import<'a>(program: &'a CompactProgram, name: &str) -> &'a Native {
    program.modules[program.root.index()]
        .native_imports
        .iter()
        .find(|import| import.instance.declaration.name() == Some(name))
        .unwrap()
}

#[test]
fn linking_rejects_a_different_verified_callable_requirement_for_apply() {
    let cancel = CancellationToken::default();
    let authorized = provider(owner());
    let alternate = nominal(
        &authorized.identity,
        DefinitionKind::Trait,
        "TransformAgain",
    );
    let next = alternate
        .declaration
        .child(DefinitionKind::Method, "next", 0)
        .unwrap();
    let original = compile_with(URI, SOURCE, |_| authorized.clone(), &cancel);
    let original = VerifiedCompactProgram::new(original, &cancel).unwrap();
    let trusted = original.program();
    let installation = bindings(&authorized, true, trusted);
    for name in ["apply", "apply_meter"] {
        let original = apply_import(trusted, name);
        let mut provider = authorized.clone();
        let declaration = provider
            .native_declarations
            .iter_mut()
            .find(|decl| decl.declaration == original.instance.declaration)
            .unwrap();
        let [required] = declaration.callable_requirements.as_mut_slice() else {
            panic!("expected one declared callback");
        };
        required.member = next.clone();
        required.interface = alternate.clone();

        let draft = compile_with(URI, SOURCE, |_| provider, &cancel);
        let verified = VerifiedCompactProgram::new(draft, &cancel).unwrap();
        let candidate = apply_import(verified.program(), name);
        assert_eq!(candidate.instance, original.instance);
        assert_eq!(candidate.signature, original.signature);
        let before = trusted.target(original.callbacks[0]).unwrap();
        let after = verified.program().target(candidate.callbacks[0]).unwrap();
        assert_ne!(before, after);
        let bindings = Bindings {
            native: installation.native.clone(),
            ..Bindings::default()
        };
        assert_eq!(
            StagedProgram::link_with_bindings(verified, bindings, &cancel).unwrap_err(),
            LinkError::NativeImport {
                declaration: original.instance.declaration.clone(),
                source: NativeLinkFault::Mismatch,
            },
        );
    }
    StagedProgram::link_with_bindings(original, installation, &cancel).unwrap();
}
