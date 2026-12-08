//! Warmed Compact invocations must reuse the outgoing argument banks.
use super::native_allocations_counter::{Counts, measured, verify_counter};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::compact::{
    artifact::CompactArtifact, verify::VerifiedCompactProgram, word::Opcode,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    ids::FunctionRef,
    native_import::binding_id,
};
use kagari_mir::passes::{OptLevel, PassOptions};
use kagari_runtime::compact::{
    CompactProviders, HostPackage, NativeArray, NativeCtx, NativeFault, NativeFn, NativeRef,
    Parameters, Program,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{hint::black_box, slice};

struct Add;

impl NativeFn for Add {
    type Args = (i32, i32);
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (left, right): Self::Args) -> Result<i32, NativeFault> {
        Ok(left + right)
    }
}

struct Sum;

impl NativeFn for Sum {
    type Args = (NativeArray<i32>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (values,): (NativeRef<'call, NativeArray<i32>>,),
    ) -> Result<i32, NativeFault> {
        let len = cx.array_len(&values)?;
        let mut total = 0;
        for index in 0..len {
            if index % 1024 == 0 && cx.cancel().check().is_err() {
                return Err(NativeFault::Failed("cancelled array reduction"));
            }
            total += cx.array_element(&values, index)?.expect("in bounds");
        }
        assert_eq!(cx.array_element(&values, len)?, None);
        Ok(total)
    }
}

fn provider(identity: ModuleIdentity) -> ExecutableModule {
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let signature = |name: &str, params: Vec<(&str, Ty)>| {
        let id = binding_id(&identity, name).unwrap();
        NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: name.into(),
                    params: params
                        .into_iter()
                        .map(|(name, ty)| Param {
                            name: name.into(),
                            ty,
                            mutable: false,
                        })
                        .collect(),
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: i32_ty.clone(),
                },
                implementation: CallableImplementation::Native(id),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }
    };
    ExecutableModule {
        identity: identity.clone(),
        native_declarations: vec![
            signature("add", vec![("a", i32_ty.clone()), ("b", i32_ty.clone())]),
            signature("sum", vec![("values", Ty::array(Box::new(i32_ty.clone())))]),
        ],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}

fn program(cancel: &CancellationToken) -> Program {
    let root = ModuleIdentity::root("allocation");
    let provider = provider(ModuleIdentity::new("measure", ["bindings"]).unwrap());
    let scopes = PackageEnvironment::new(
        [
            (
                root.package().clone(),
                PackageScope {
                    dependency_aliases: [("measure".into(), provider.identity.package().clone())]
                        .into(),
                    ..Default::default()
                },
            ),
            (provider.identity.package().clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let captured = [
        (
            "allocation.kgr",
            root.clone(),
            include_str!("../fixtures/native/allocation-native-boundaries.kgr"),
        ),
        (
            "bindings.kgr",
            provider.identity.clone(),
            include_str!("../fixtures/native/allocation-boundaries-provider.kgr"),
        ),
    ]
    .into_iter()
    .map(|(name, module, text)| CapturedSource {
        key: name.into(),
        display_name: name.into(),
        module,
        text: text.into(),
    })
    .collect();
    let mut sources = SourceDatabase::default();
    let sources = sources.replace_captured(captured, scopes, cancel).unwrap();
    let file = sources.module(&root).unwrap().id();
    let sources = include_foundation(sources, cancel).unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(file, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, &provider)],
        cancel,
    )
    .unwrap();
    let lowering = MirLoweringOptions {
        cancel: cancel.clone(),
        optimization: PassOptions {
            level: OptLevel::None,
            ..Default::default()
        },
        ..Default::default()
    };
    let mir = lower_program_with_demands(&input, &lowering, None).unwrap();
    let draft = compact_emit::emit_with_level(&mir, OptLevel::None, cancel).unwrap();
    let verified = VerifiedCompactProgram::new(draft, cancel).unwrap();
    for (name, opcode) in [
        ("scalar", Opcode::CallNative),
        ("bulk", Opcode::CallNative),
        ("script_caller", Opcode::CallDirect),
    ] {
        let index = verified
            .program()
            .functions
            .iter()
            .position(|body| body.identity.declaration.name() == Some(name))
            .unwrap();
        assert!(
            verified
                .instructions(FunctionRef::new(index))
                .unwrap()
                .iter()
                .any(|instruction| instruction.opcode == opcode)
        );
    }
    let bytes = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (verified, source) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let core = CompactProviders::core(cancel).unwrap();
    let (engine, ()) =
        HostPackage::install_with_providers(core, slice::from_ref(&provider), cancel, |package| {
            package.bind_native::<Add>(&provider.native_declarations[0].declaration)?;
            package.bind_native::<Sum>(&provider.native_declarations[1].declaration)
        })
        .unwrap();
    engine.link(verified, cancel).unwrap()
}

fn sample<'a, A: Parameters>(
    program: &Program,
    entry: &str,
    args: A::Inputs<'a>,
    expected: i32,
    cancel: &CancellationToken,
) -> Counts
where
    A::Inputs<'a>: Copy,
{
    let function = program.bind::<A, i32>(entry).unwrap();
    let mut actor = program.runtime(Default::default());
    let mut run = || {
        assert_eq!(
            black_box(actor.call(function, args, cancel).unwrap()),
            expected
        );
    };
    run();
    measured(run).0
}

#[test]
fn warmed_scalar_and_array_read_boundaries_add_no_allocations() {
    verify_counter();
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let scalar =
        |count| sample::<(i32, i32, u64)>(&program, "scalar", (20, 22, count), 42, &cancel);
    assert_eq!(scalar(1), scalar(1000));
    for length in [0, 16, 16_384] {
        let bulk =
            |count| sample::<(u64, u64)>(&program, "bulk", (length, count), length as i32, &cancel);
        assert_eq!(bulk(1), bulk(64), "length {length}");
    }
}

#[test]
fn warmed_script_argument_windows_reuse_their_banks() {
    verify_counter();
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let script =
        |count| sample::<(i32, i32, u64)>(&program, "script_caller", (20, 11, count), 42, &cancel);
    assert_eq!(script(1), script(1000));
}
