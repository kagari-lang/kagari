use std::{marker::PhantomData, slice, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::NativeImport,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    heap::storage::native::{NativeEdges, NativePayload},
    native::binding::{
        Managed, ManagedOutput, NativeBindings, NativeFault, NativeFn, NativeLinkFault, NativeRef,
        ReferenceType, typed,
    },
    vm::{Argument, Fault, Limits, Value, Vm, native::NativeCtx},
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
    let apply = native_import(&owner, "apply", vec![], vec![], int.clone());
    let t = GenericParam {
        owner: (&apply.instance.declaration).into(),
        position: 0,
    };
    let mut apply = declaration(apply, vec![param("value", t.as_type())], vec![t.clone()]);
    apply.function.signature.bounds = GenericBound::normalize(
        vec![GenericBound {
            ty: t.as_type(),
            constraints: vec![
                transform.clone(),
                nominal(&owner, DefinitionKind::Trait, "TransformAgain"),
            ],
        }],
        &CancellationToken::default(),
    )
    .unwrap();
    apply.callable_requirements = vec![NativeCallableRequirement {
        receiver: t.as_type(),
        interface: transform.clone(),
        member: step,
        arguments: vec![],
    }];
    let mut upcast = declaration(
        native_import(&owner, "upcast", vec![], vec![], Ty::interface(transform)),
        vec![param("value", input.clone())],
        vec![],
    );
    upcast.concrete_result = Some(input);
    let create = declaration(
        native_import(&owner, "meter", vec![], vec![], meter.clone()),
        vec![param("value", int.clone())],
        vec![],
    );
    let add = declaration(
        native_import(&owner, "add", vec![], vec![], int.clone()),
        vec![param("meter", meter), param("value", int)],
        vec![],
    );
    let mut step = native_import(
        &owner,
        "step",
        vec![],
        vec![],
        Ty::builtin(BuiltinType::I32),
    );
    step.instance.declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Impl, "", 1)
        .unwrap()
        .child(DefinitionKind::Method, "step", 0)
        .unwrap();
    step.binding = step.instance.declaration.clone();
    let step = declaration(step, vec![param("self", Meter::ty())], vec![]);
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
        native_declarations: vec![apply, upcast, create, add, step],
        native_storage: vec![storage],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn bindings(provider: &ExecutableModule, with_step: bool) -> Bindings {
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
    let apply = authorized("apply");
    bindings
        .bind_operation(apply.clone(), typed::<Apply<Input>>())
        .unwrap();
    bindings
        .bind_operation(apply, typed::<Apply<Meter>>())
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
    let missing = bindings(&authorized, false);
    let complete = bindings(&authorized, true);
    let verifier = || VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    assert!(matches!(
        StagedProgram::link_with_bindings(verifier(), missing, &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
            if declaration.name() == Some("apply")
    ));
    let verified = verifier();
    let [run, update, select] =
        ["run", "update", "select_native"].map(|name| function(&verified, name).1);
    let linked = StagedProgram::link_with_bindings(verified, complete, &cancel).unwrap();
    let [run, update, select] = [run, update, select].map(|id| linked.bind_named(&id).unwrap());
    let mut vm = Vm::dedicated(linked.image, Limits::default());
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

fn apply_import<'a>(program: &'a CompactProgram, argument: &Ty) -> &'a NativeImport {
    program.modules[program.root.index()]
        .native_imports
        .iter()
        .find(|import| {
            import.instance.declaration.name() == Some("apply")
                && import.instance.arguments == slice::from_ref(argument)
        })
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
    let apply_id = authorized.native_declarations[0].declaration.clone();
    let mut candidate_provider = authorized.clone();
    let required = &mut candidate_provider.native_declarations[0].callable_requirements[0];
    required.member = alternate
        .declaration
        .child(DefinitionKind::Method, "next", 0)
        .unwrap();
    required.interface = alternate;

    let original = compile_with(URI, SOURCE, |_| authorized.clone(), &cancel);
    let candidate = compile_with(URI, SOURCE, |_| candidate_provider, &cancel);
    for argument in [Input::ty(), Meter::ty()] {
        let original = apply_import(&original, &argument);
        let candidate = apply_import(&candidate, &argument);
        assert_eq!(candidate.instance, original.instance);
        assert_eq!(candidate.binding, original.binding);
        assert_eq!(candidate.signature, original.signature);
        let [original] = original.callables.as_slice() else {
            panic!("expected one original callable slot");
        };
        let [candidate] = candidate.callables.as_slice() else {
            panic!("expected one candidate callable slot");
        };
        assert_eq!(candidate.signature, original.signature);
        assert_ne!(candidate.requirement.member, original.requirement.member);
    }

    let installation = bindings(&authorized, true);
    let original = VerifiedCompactProgram::new(original, &cancel).unwrap();
    StagedProgram::link_with_bindings(
        original,
        Bindings {
            native: installation.native.clone(),
            ..Bindings::default()
        },
        &cancel,
    )
    .unwrap();
    let candidate = VerifiedCompactProgram::new(candidate, &cancel).unwrap();
    assert_eq!(
        StagedProgram::link_with_bindings(candidate, installation, &cancel).unwrap_err(),
        LinkError::NativeImport {
            declaration: apply_id,
            source: NativeLinkFault::Mismatch,
        },
    );
}
