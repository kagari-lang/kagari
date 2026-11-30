//! Standard provider preparation shared by independent contract cases.
use crate::{
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::{CheckedModule, analysis::SourceAnalysis},
        source_bindings::{NativeBindings, NativeCallableContract, NativeTarget},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata},
};
use kagari_hir::analysis::AnalysisDatabase;
use kagari_runtime::{
    host::{HostCallContext, HostError},
    native::{assembly::authoring::PendingBinding, host},
    value::view::ValueView,
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::SourceSnapshot,
};
use kagari_stdlib::io::{self, OutputBindings};
use kagari_types::declaration::host::HostCallPolicy;
use std::{
    slice,
    sync::{Mutex, OnceLock},
};

pub(super) fn engine(vector: bool) -> KagariEngine {
    static BASELINE: OnceLock<Mutex<KagariEngine>> = OnceLock::new();
    static VECTOR: OnceLock<Mutex<KagariEngine>> = OnceLock::new();
    let baseline = if vector { &VECTOR } else { &BASELINE };
    baseline
        .get_or_init(|| {
            let observer = vector.then(|| {
                vector_binding(|_, _| {
                    Err(HostError::new("compilation-only provider must not execute"))
                })
            });
            Mutex::new(with_bindings(io::bindings(|_, _, _| Ok(())), observer))
        })
        .lock()
        .unwrap()
        .new_session(Default::default())
}

pub(super) fn check_publication(sources: SourceSnapshot, root: FileId) -> CheckedModule {
    // This scalar publication fixture needs no native declarations; check the
    // explicit source closure independently of the standard provider baseline.
    let mut analysis = AnalysisDatabase::new("/language-contract").unwrap();
    let cancel = CancellationToken::default();
    let snapshot = analysis.snapshot(sources, &cancel).unwrap();
    SourceAnalysis::new(snapshot, root, None)
        .unwrap()
        .check(&cancel)
        .unwrap()
}

pub(super) fn observe_package() -> PackageId {
    PackageId("observe".into())
}

pub(super) fn vector_binding(
    callback: impl for<'a> Fn(
        &mut HostCallContext<'a>,
        &[ValueView<'a>],
    ) -> Result<ValueView<'a>, HostError>
    + Send
    + Sync
    + 'static,
) -> (HostCallPolicy, PendingBinding) {
    let policy = HostCallPolicy {
        passing: vec![],
        effects: Default::default(),
    };
    let pending = PendingBinding::implementation(host::callback(policy.clone(), callback));
    (policy, pending)
}

pub(super) fn with_bindings(
    output: OutputBindings,
    observer: Option<(HostCallPolicy, PendingBinding)>,
) -> KagariEngine {
    let mut builder = KagariEngine::builder().unwrap();
    let cancel = CancellationToken::default();
    if let Some((policy, pending)) = observer {
        let package = observe_package();
        let declaration = ModuleDecl::from_source(
            ModuleIdentity {
                package: package.clone(),
                path: vec![],
            },
            include_str!("../../../tests/fixtures/language/language_contract/observe-vector.kgr"),
        )
        .unwrap();
        let mut bindings = NativeBindings::new(&declaration);
        bindings
            .bind_contract(
                NativeTarget::Function { name: "vector" },
                move |signature, _| {
                    Ok(DefinitionMetadata::checked(
                        signature.definitions().clone(),
                        NativeCallableContract {
                            host_policy: Some(policy),
                            ..Default::default()
                        },
                        &Default::default(),
                    )
                    .unwrap())
                },
                pending,
            )
            .unwrap();
        let packages =
            PackageEnvironment::new([(package, PackageScope::default())].into()).unwrap();
        builder
            .install_standard_and_providers(
                Some(output),
                slice::from_ref(&declaration),
                packages,
                vec![bindings],
                Default::default(),
                &cancel,
            )
            .unwrap();
    } else {
        builder
            .install_standard_library(Some(output), &cancel)
            .unwrap();
    }
    builder.build().unwrap()
}
