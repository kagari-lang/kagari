//! Publish the sample Host API without constructing an engine or binding callbacks.
//! Run with `cargo run -p kagari --example export_declarations -- initial [path/to/Kagari.toml]`.
//! Without a path, the exporter uses `Kagari.toml` in the working directory.
//! Use `initial-with-stdlib` or `initial-with-stdlib-io` to publish the Host API and
//! the explicitly selected standard documents in the same batch.
//! The Host chooses when to run this command; `verify-no-export` compiles and
//! executes against the same in-memory declaration without publishing it.

use kagari::{
    context::ExecutionContext,
    declaration_export::{DeclarationError, ModuleDecl, export_project_declarations},
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_package::manifest::MANIFEST_NAME;
use kagari_runtime::{module::entry::ProgramEntry, native::typed::NativeContext};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_std_source::{LIBRARY, OUTPUT};
use std::{env, error::Error, process::ExitCode, slice, sync::Arc};

const PACKAGE: &str = "acme-game";
// Preserve authored Unicode, blank lines, and CRLF through publication.
const NUMBER_SOURCE: &str = "// Authored API: 雪\r\n\r\npub native fn number() -> i32;\r\n";
const RETAINED_SOURCE: &str = "pub native fn retained() -> i32;\n";

type ExampleResult<T> = Result<T, Box<dyn Error>>;

fn identity(path: &[&str]) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(PACKAGE.into()),
        path: path.iter().map(|part| (*part).into()).collect(),
    }
}

fn verify_no_export() -> ExampleResult<()> {
    let cancel = CancellationToken::default();
    let declaration = ModuleDecl::from_source(identity(&["api"]), NUMBER_SOURCE)?;
    let provider = declaration.identity().package.clone();
    let mut bindings = NativeBindings::new(&declaration);
    bindings.bind(
        NativeTarget::Function { name: "number" },
        |_: &mut NativeContext<'_>, (): ()| Ok(42_i32),
    )?;
    let mut builder = KagariEngine::builder()?;
    builder.install_source_providers(
        slice::from_ref(&declaration),
        PackageEnvironment::new([(provider.clone(), PackageScope::default())].into())?,
        vec![bindings],
        Default::default(),
        &cancel,
    )?;
    let engine = builder.build()?;

    let client = Arc::new(SourceFile::new_in_module(
        "mem://declaration-export/client.kgr",
        include_str!("../tests/fixtures/declaration_export/number.kgr"),
        ModuleIdentity {
            package: PackageId("declaration-client".into()),
            path: Vec::new(),
        },
    )?);
    let id = client.id();
    let packages = PackageEnvironment::new(
        [
            (provider.clone(), PackageScope::default()),
            (
                client.module_identity().package.clone(),
                PackageScope {
                    dependency_aliases: [("game".into(), provider)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )?;
    let source = SourceSnapshot::single_file(client).project_modules(
        |file| Some(file.module_identity().clone()),
        packages,
        &cancel,
    )?;
    let checked = engine.compile_snapshot(source, id, &cancel)?;
    let program = engine.prepare(&checked, Default::default())?;
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(program.program(), Default::default())?;
    let result = runtime.execute(&loaded, ProgramEntry::Main, &[], &context)?;
    if result.return_value.as_i32() != Some(42) {
        return Err("expected the bound number() to return 42".into());
    }
    Ok(())
}

fn standard_declarations(include_io: bool) -> Result<Vec<ModuleDecl>, DeclarationError> {
    LIBRARY
        .modules()
        .chain(
            include_io
                .then_some(())
                .into_iter()
                .flat_map(|_| OUTPUT.modules()),
        )
        .map(|(package, module)| ModuleDecl::from_source(package.identity(module), module.text))
        .collect()
}

fn run() -> ExampleResult<()> {
    let usage = "usage: export_declarations <initial|initial-with-stdlib|initial-with-stdlib-io|rootless|remove|invalid|invalid-syntax> [path/to/Kagari.toml]\n       export_declarations verify-no-export";
    let mut args = env::args_os().skip(1);
    let mode = args.next().ok_or(usage)?;
    let manifest = args.next();
    if args.next().is_some() {
        return Err(usage.into());
    }
    if mode == "verify-no-export" && manifest.is_none() {
        return verify_no_export();
    }

    let number = || ModuleDecl::from_source(identity(&["api"]), NUMBER_SOURCE);
    let retained = || ModuleDecl::from_source(identity(&[]), RETAINED_SOURCE);
    let modules = match mode.to_str() {
        Some("initial") => vec![retained()?, number()?],
        Some(mode @ ("initial-with-stdlib" | "initial-with-stdlib-io")) => {
            let mut modules = vec![retained()?, number()?];
            modules.extend(standard_declarations(mode == "initial-with-stdlib-io")?);
            modules
        }
        Some("rootless") => vec![number()?],
        Some("remove") => vec![retained()?],
        Some("invalid") => {
            let api = number()?;
            vec![api.clone(), api]
        }
        Some("invalid-syntax") => vec![
            ModuleDecl::from_source(
                identity(&[]),
                format!("{RETAINED_SOURCE}// Not published\n"),
            )?,
            ModuleDecl::from_source(identity(&["api"]), "pub native fn number( -> i32;\n")?,
        ],
        _ => return Err(usage.into()),
    };
    let manifest_path = manifest.unwrap_or_else(|| MANIFEST_NAME.into());
    export_project_declarations(&modules, manifest_path)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
