//! Publish the sample Host API without constructing an engine or binding callbacks.
//! Run with `cargo run -p kagari --example export_declarations -- initial [path/to/Kagari.toml]`.
//! Without a path, the exporter uses `Kagari.toml` in the working directory.
//! Use `initial-with-stdlib` or `initial-with-stdlib-io` to publish the Host API and
//! the explicitly selected standard documents in the same batch.
//! The Host chooses when to run this command; `verify-no-export` compiles and
//! executes against the same in-memory declaration without publishing it.

use kagari::{
    HostPackage,
    declaration_export::{ModuleDecl, export_project_declarations},
    engine::source::{SourceSession, prepare},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_package::manifest::MANIFEST_NAME;
use kagari_runtime::compact::{CompactProviders, NativeCtx, NativeFault, NativeFn, typed};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_std_source::{LIBRARY, OUTPUT};
use kagari_types::{declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty};
use std::{env, error::Error, process::ExitCode, slice, sync::Arc};

const PACKAGE: &str = "acme-game";
// Preserve authored Unicode, blank lines, and CRLF through publication.
const NUMBER_SOURCE: &str = "// Authored API: 雪\r\n\r\npub native fn number() -> i32;\r\n";
const RETAINED_SOURCE: &str = "pub native fn retained() -> i32;\n";

type ExampleResult<T> = Result<T, Box<dyn Error>>;

fn identity(path: &[&str]) -> ModuleIdentity {
    ModuleIdentity::new(PACKAGE, path).unwrap()
}

struct Number;

impl NativeFn for Number {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        Ok(42)
    }
}

fn verify_no_export() -> ExampleResult<()> {
    let cancel = CancellationToken::default();
    let owner = identity(&["api"]);
    let client = ModuleIdentity::root("declaration-client");
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("game".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )?;
    let binding = binding_id(&owner, "number")?;
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "number".into(),
                    params: vec![],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: Ty::builtin(BuiltinType::I32),
                },
                implementation: CallableImplementation::Native(binding.clone()),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let declaration =
        SourceFile::new_in_module("mem://declaration-export/api.kgr", NUMBER_SOURCE, owner)?;
    let declarations =
        SourceSnapshot::single_file(Arc::new(declaration)).with_packages(packages.clone());
    let session = SourceSession::core(None, &cancel)?.with_providers(
        declarations,
        vec![provider.clone()],
        &cancel,
    )?;
    let client = SourceFile::new_in_module(
        "mem://declaration-export/client.kgr",
        include_str!("../tests/fixtures/declaration_export/number.kgr"),
        client,
    )?;
    let file = client.id();
    let sources = SourceSnapshot::single_file(Arc::new(client)).with_packages(packages);
    let checked = session.compile_snapshot(sources, file, &cancel)?;
    let verified = prepare(&checked, &Default::default())?;
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel)?,
        slice::from_ref(&provider),
        &cancel,
        |package| package.bind_native(&binding, typed::<Number>()),
    )?;
    let program = engine.link(verified, &cancel)?;
    let result = program.runtime(Default::default()).run_entry(&cancel)?;
    if result.scalar::<i32>() != Some(42) {
        return Err("expected the bound number() to return 42".into());
    }
    Ok(())
}

fn standard_declarations(include_io: bool) -> ExampleResult<Vec<ModuleDecl>> {
    LIBRARY
        .modules()
        .chain(
            include_io
                .then_some(())
                .into_iter()
                .flat_map(|_| OUTPUT.modules()),
        )
        .map(|(package, module)| {
            Ok(ModuleDecl::from_source(
                package.identity(module)?,
                module.text,
            )?)
        })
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
