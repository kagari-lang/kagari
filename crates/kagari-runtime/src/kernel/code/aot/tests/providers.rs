use super::{ENTERED, StaticCode, descriptor, main_id, seal};
use crate::kernel::{
    api::engine::Engine,
    code::Bindings,
    native::binding::{NativeBindings, NativeFault, NativeFn},
    vm::{Fault, Limits, driver::DriveStatus, native::NativeCtx},
};
use kagari_base::cancellation::CancellationToken;
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty};
use std::sync::Arc;

const URI: &str = "compact-kernel-aot-provider.kgr";
const SOURCE: &str = include_str!("../../../../../tests/fixtures/compact-kernel-aot-provider.kgr");

struct HostAnswer;

impl NativeFn for HostAnswer {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        Ok(19)
    }
}

#[test]
fn native_artifact_entry_links_with_installed_providers_for_ordinary_calls() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(URI, SOURCE));
    let identity = file.module_identity().clone();
    let root = file.id();
    let declaration = binding_id(&identity, "host_answer").unwrap();
    let provider = NativeDeclaration {
        declaration: declaration.clone(),
        function: FnDecl {
            signature: FnSignatureCore {
                name: "host_answer".into(),
                params: vec![],
                generic_params: vec![],
                bounds: vec![],
                return_type: Ty::builtin(BuiltinType::I32),
            },
            implementation: CallableImplementation::Native(declaration),
            host_policy: None,
            method_policy: Default::default(),
        },
        callable_requirements: vec![],
        concrete_result: None,
    };
    let mut installed = NativeBindings::default();
    installed.bind::<HostAnswer>(provider.clone()).unwrap();
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![provider],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let checked = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let source = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&provider.identity, &provider)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&source, &Default::default(), None).unwrap();
    let product = seal(compact_emit::emit(&mir, &cancel).unwrap(), &cancel);
    let successor = product.program().clone();
    let id = main_id(&product);
    let owner = product.owner_module(id).unwrap();
    let native = descriptor(&product, id, Arc::new(StaticCode));
    let engine = Engine::new(Bindings {
        native: Some(Arc::new(installed)),
        ..Default::default()
    });
    // SAFETY: the static native entry implements this fixture's exact main body and ABI.
    let program = unsafe { engine.link_native_entry(product, owner, native, &cancel) }.unwrap();
    let delegated = program.bind::<(), i32>("delegated").unwrap();
    let mut actor = program.runtime(Limits::default());
    ENTERED.set(0);
    assert!(
        matches!(actor.start_entry(&cancel), Err(error) if matches!(error.fault, Fault::SuspensionUnavailable))
    );
    assert_eq!(actor.drive_bounded(1).unwrap(), DriveStatus::Idle);
    assert_eq!(actor.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    assert_eq!(actor.call(delegated, (), &cancel).unwrap(), 19);
    assert_eq!(
        ENTERED.get(),
        1,
        "only the artifact entry ran as native code"
    );

    let shared = program.into_shared();
    let mut subscribed = shared.runtime(Limits::default());
    let update = shared.prepare_update(successor, &cancel).unwrap();
    shared.publish(update).unwrap();
    let mut fresh = shared.runtime(Limits::default());
    for actor in [&mut subscribed, &mut fresh] {
        assert!(
            matches!(actor.run_entry(&cancel), Err(error) if matches!(error.fault, Fault::AotUnavailable))
        );
    }
    assert_eq!(ENTERED.get(), 1);
}
