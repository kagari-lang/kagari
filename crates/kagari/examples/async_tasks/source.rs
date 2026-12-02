//! Compile the example with the authored standard and I/O providers.
#[path = "../support/authored.rs"]
mod authored;

use super::provider::FakeIo;
use kagari::{
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::CheckedModule,
        source_bindings::{BindingError, NativeBindings, NativeTarget},
    },
};
use kagari_runtime::native::adapter::Async;
use kagari_source::package::PackageEnvironment;
use std::error::Error;

pub fn compile(io: &FakeIo) -> Result<(KagariEngine, CheckedModule), Box<dyn Error>> {
    let cancel = Default::default();
    let declarations = [
        ModuleDecl::from_source(
            authored::module("demo", &["rpc"]),
            include_str!("request.kgr"),
        )?,
        ModuleDecl::from_source(
            authored::module("demo", &["database"]),
            include_str!("request.kgr"),
        )?,
    ];
    let demo = declarations[0].identity().package();
    let bindings = declarations
        .iter()
        .zip(["demo::rpc", "demo::database"])
        .map(|(declaration, service)| {
            let mut bindings = NativeBindings::new(declaration);
            bindings.bind::<Async<(i32,)>, i32>(
                NativeTarget::Function { name: "request" },
                io.request(service),
            )?;
            Ok(bindings)
        })
        .collect::<Result<Vec<_>, BindingError>>()?;
    let mut builder = KagariEngine::builder()?;
    builder
        .install_standard_and_providers(
            None,
            &declarations,
            PackageEnvironment::new([(demo.clone(), Default::default())].into())?,
            bindings,
            Default::default(),
            &cancel,
        )
        .map_err(|error| format!("{error:?}"))?;
    let engine = builder.build().map_err(|error| format!("{error:?}"))?;
    let client = authored::module("async-tasks-client", &[]);
    let packages = PackageEnvironment::new(
        [
            (demo.clone(), Default::default()),
            (
                client.package().clone(),
                authored::depends_on([("demo", demo)]),
            ),
        ]
        .into(),
    )?;
    let (source, file) = authored::capture(
        &client,
        include_str!("script.kgr"),
        &declarations,
        packages,
        &cancel,
    )?;
    let source = engine
        .prepare_snapshot(source, [client.package()], &cancel)
        .map_err(|error| format!("{error:?}"))?;
    let checked = engine
        .compile_snapshot(source, file, &cancel)
        .map_err(|error| format!("{error:?}"))?;
    Ok((engine, checked))
}

pub fn artifact_bytes(
    engine: &KagariEngine,
    checked: &CheckedModule,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let artifact = engine
        .emit_artifact(checked, Default::default())
        .map_err(|error| format!("{error:?}"))?;
    Ok(artifact.records().to_bytes(artifact.definitions())?)
}
