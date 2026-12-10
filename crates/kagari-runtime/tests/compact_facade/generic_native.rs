use std::slice;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
        native::NativeStorageLayout,
    },
    native_import::binding_id,
};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, GenericCtx, GenericLane, GenericNativeFn, GenericOutput,
        GenericParam, GenericResult, HostPackage, Limits, LinkError, ManagedType, NativeFault,
        NativeLinkFault, NativeRoot, NativeTarget, Program, StringRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    language::{binding::option_declaration, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam as TypeParameter, NominalTy, Ty},
};

use crate::{authored_fixture::native_decl, compact_fixture::compile_fixture};

const URI: &str = "external-generic-storage.kgr";
const SOURCE: &str = include_str!("../fixtures/providers/external-generic-storage.kgr");
const PACKAGE: &str = "external-generic-storage";
const TARGET: NativeTarget = NativeTarget::new(PACKAGE, &[], "C");
const ELEMENT: GenericParam = GenericParam::TypeParam(0);
const CONTAINER: GenericParam = GenericParam::Managed {
    target: TARGET,
    arguments: &[0],
};
const BOOL: GenericParam = GenericParam::Builtin(BuiltinType::Bool);
const WRONG_LANE: &str = "generic Native lane belongs to a different owner, position or scope";
const WRONG_TYPE: &str = "generic Native value has the wrong exact type or output shape";

type Payload = ();

struct StringContainer;

impl ManagedType for StringContainer {
    const TARGET: NativeTarget = TARGET;

    fn type_arguments() -> Vec<Ty> {
        vec![Ty::builtin(BuiltinType::String)]
    }
}

struct Make;

impl GenericNativeFn for Make {
    const PARAMETERS: &'static [GenericParam] = &[ELEMENT];
    const RESULT: GenericResult = GenericResult::Value(CONTAINER);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let value = cx.arg(0)?;
        let owner = cx.alloc(())?;
        let source = cx.lane(&owner, 0)?;
        let spare = cx.lane(&owner, 1)?;
        cx.resize::<Payload>(&owner, &[(source, 1), (spare, 1)])?;
        cx.push::<Payload>(&owner, source, &value)?;
        Ok(GenericOutput::Value(owner))
    }
}

struct Transfer;

impl GenericNativeFn for Transfer {
    const PARAMETERS: &'static [GenericParam] = &[CONTAINER, CONTAINER, BOOL];
    const RESULT: GenericResult = GenericResult::Option(ELEMENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let source = cx.arg(0)?;
        let destination = cx.arg(1)?;
        let wrong_type = cx.arg(2)?;
        let input = cx.lane(&source, 0)?;
        let occupied = cx.lane(&destination, 0)?;
        let output = cx.lane(&destination, 1)?;
        let Some(value) = cx.pop::<Payload>(&source, input)? else {
            return Ok(GenericOutput::Option(None));
        };

        // All three credentials refer to lanes of the very same T.
        assert!(matches!(
            cx.check_lane(&destination, occupied, 1),
            Err(NativeFault::Failed(WRONG_LANE))
        ));
        assert!(matches!(
            cx.set::<Payload>(&destination, input, 0, &value),
            Err(NativeFault::Failed(WRONG_LANE))
        ));
        cx.check_lane(&destination, output, 1)?;
        assert!(matches!(
            cx.push::<Payload>(&destination, output, &wrong_type),
            Err(NativeFault::Failed(WRONG_TYPE))
        ));
        assert_eq!(cx.len::<Payload>(&destination, output)?, 0);

        // The lane ID cannot cross owners, but the popped value can.
        cx.push::<Payload>(&destination, output, &value)?;
        Ok(GenericOutput::Option(
            cx.pop::<Payload>(&destination, output)?,
        ))
    }
}

struct WrongTransfer;

impl GenericNativeFn for WrongTransfer {
    const PARAMETERS: &'static [GenericParam] = Transfer::PARAMETERS;
    const RESULT: GenericResult = GenericResult::Option(GenericParam::Builtin(BuiltinType::I32));

    fn call<'a>(_: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        panic!("an incompatible specialization must not link")
    }
}

struct Refresh;

impl GenericNativeFn for Refresh {
    const PARAMETERS: &'static [GenericParam] = &[CONTAINER, GenericParam::TypeParam(1)];
    const RESULT: GenericResult = GenericResult::Option(ELEMENT);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let owner = cx.arg(0)?;
        let worker = cx.arg(1)?;
        let lane = cx.lane(&owner, 0)?;
        let previous = cx.with_temp_value(|inner| {
            let Some(previous) = inner.pop::<Payload>(&owner, lane)? else {
                return Ok(None);
            };
            let fresh = inner.invoke_selected(0, &[&worker])?;
            inner.push::<Payload>(&owner, lane, &fresh)?;
            Ok(Some(previous))
        })?;
        Ok(GenericOutput::Option(previous))
    }
}

#[test]
fn external_generic_provider_runs_from_source_and_standalone_bytecode() {
    let cancel = CancellationToken::default();
    let provider = declarations();
    let file = SourceFile::new_in_module(URI, SOURCE, provider.identity.clone()).unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let source_product = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let from_source = install::<Transfer>(&provider, &cancel)
        .link(source_product, &cancel)
        .unwrap();
    assert_roundtrip(&from_source, &cancel);

    let bytes = CompactArtifact::from_verified(
        VerifiedCompactProgram::new(draft, &cancel).unwrap(),
        &cancel,
    )
    .unwrap()
    .to_bytes(&cancel)
    .unwrap();
    let load = || {
        let (product, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        product
    };
    let Err(error) = install::<WrongTransfer>(&provider, &cancel).link(load(), &cancel) else {
        panic!("Option<i32> cannot implement transfer for every T");
    };
    let transfer = binding_id(&provider.identity, "transfer").unwrap();
    assert!(
        matches!(&error, LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch }
            if declaration == &transfer),
        "{error:?}"
    );

    let from_artifact = install::<Transfer>(&provider, &cancel)
        .link(load(), &cancel)
        .unwrap();
    assert_roundtrip(&from_artifact, &cancel);
    assert_collecting_callback(&from_artifact, &cancel);
}

fn assert_roundtrip(program: &Program, cancel: &CancellationToken) {
    let mut actor = program.runtime(Limits::default());
    let result = actor.run_entry(cancel).unwrap().string_root().unwrap();
    assert_eq!(actor.string(&result).unwrap(), "-123456789|250|lane 🦀");
}

fn assert_collecting_callback(program: &Program, cancel: &CancellationToken) {
    let stage = program
        .bind::<(i32,), NativeRoot<StringContainer>>("stage")
        .unwrap();
    let collect = program
        .bind::<(NativeRoot<StringContainer>, i32), StringRoot>("collect")
        .unwrap();
    for retain_ballast in [true, false] {
        let mut actor = program.runtime(Limits {
            max_heap_bytes: 8 * 1024,
            ..Limits::default()
        });
        // End the staging call before the pop so no script frame or external root
        // retains the interpolated String once it leaves the lane.
        let owner = actor.call(stage, (17,), cancel).unwrap();
        let ballast = actor.root_string(&"b".repeat(6 * 1024), cancel).unwrap();
        // step's 4 KiB array cannot fit alongside the 6 KiB ballast. With the
        // ballast dropped, success requires reclaiming it during that call.
        let ballast = retain_ballast.then_some(ballast);
        let result = actor.call(collect, (&owner, 23), cancel);
        if let Some(ballast) = ballast {
            let Err(error) = result else {
                panic!("step's array must not fit alongside live ballast");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(
                error.location().unwrap().function().declaration.name(),
                Some("step")
            );
            assert_eq!(actor.string(&ballast).unwrap().len(), 6 * 1024);
        } else {
            assert_eq!(
                actor.string(&result.unwrap()).unwrap(),
                "stored 17|fresh 🦀 23"
            );
        }
    }
}

fn install<N: GenericNativeFn>(provider: &ExecutableModule, cancel: &CancellationToken) -> Engine {
    let id = |name| binding_id(&provider.identity, name).unwrap();
    HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(provider),
        cancel,
        |package| {
            package.bind_generic_storage::<Payload>(
                &provider.native_storage[0].declaration,
                &[GenericLane::TypeParam(0), GenericLane::TypeParam(0)],
            )?;
            package.bind_generic_native::<Make>(&id("make"))?;
            package.bind_generic_native::<N>(&id("transfer"))?;
            package.bind_generic_native::<Refresh>(&id("refresh"))
        },
    )
    .unwrap()
    .0
}

fn declarations() -> ExecutableModule {
    let identity = ModuleIdentity::new::<&str>(PACKAGE, []).unwrap();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let storage = root.child(DefinitionKind::NativeType, "C", 0).unwrap();
    let application = |element| {
        Ty::native_object(NominalTy {
            declaration: storage.clone(),
            arguments: vec![element],
            associated_types: Default::default(),
        })
    };
    let option = |element| {
        Ty::enumeration(NominalTy {
            declaration: option_declaration(),
            arguments: vec![element],
            associated_types: Default::default(),
        })
    };

    let make = binding_id(&identity, "make").unwrap();
    let element = type_parameter(&make, 0);
    let mut make = native_decl(
        make,
        [("value", element.as_type())],
        application(element.as_type()),
    );
    make.function.signature.generic_params = vec![element];

    let transfer = binding_id(&identity, "transfer").unwrap();
    let element = type_parameter(&transfer, 0);
    let owner = application(element.as_type());
    let mut transfer = native_decl(
        transfer,
        [
            ("source", owner.clone()),
            ("destination", owner),
            ("wrong_type", Ty::builtin(BuiltinType::Bool)),
        ],
        option(element.as_type()),
    );
    transfer.function.signature.generic_params = vec![element];

    let refresh = binding_id(&identity, "refresh").unwrap();
    let element = type_parameter(&refresh, 0);
    let worker = type_parameter(&refresh, 1);
    let interface = root.child(DefinitionKind::Trait, "Refresh", 0).unwrap();
    let member = interface.child(DefinitionKind::Method, "step", 0).unwrap();
    let interface = NominalTy {
        declaration: interface,
        arguments: vec![element.as_type()],
        associated_types: Default::default(),
    };
    let mut refresh = native_decl(
        refresh,
        [
            ("owner", application(element.as_type())),
            ("worker", worker.as_type()),
        ],
        option(element.as_type()),
    );
    refresh.function.signature.bounds = vec![GenericBound {
        ty: worker.as_type(),
        constraints: vec![interface.clone()],
    }];
    refresh
        .callable_requirements
        .push(NativeCallableRequirement {
            receiver: worker.as_type(),
            interface,
            member,
            arguments: vec![],
        });
    refresh.function.signature.generic_params = vec![element, worker];

    ExecutableModule {
        identity,
        native_declarations: vec![make, transfer, refresh],
        native_storage: vec![TypeDeclaration {
            declaration: storage.clone(),
            definition: TypeDef {
                name: "C".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![type_parameter(&storage, 0)],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn type_parameter(owner: &DefinitionId, position: usize) -> TypeParameter {
    TypeParameter {
        owner: owner.clone().into(),
        position,
    }
}
