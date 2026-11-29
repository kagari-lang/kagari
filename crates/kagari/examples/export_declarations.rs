//! Publish the sample Host API without constructing an engine or binding callbacks.
//! Run with `cargo run -p kagari --example export_declarations -- initial [path/to/Kagari.toml]`.
//! Without a path, the exporter uses `Kagari.toml` in the working directory.
//! The Host chooses when to run this command; ordinary script compilation is separate.

use kagari::{declaration_export::export_project_declarations, engine::KagariEngine};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext, metadata::DefinitionMetadata,
};
use kagari_hir::imports::environment::{ImportEnvironment, ModuleScope};
use kagari_package::manifest::MANIFEST_NAME;
use kagari_runtime::native::{builder::ModuleBuilder, typed::NativeContext};
use kagari_source::source::SourceFile;
use kagari_types::{
    callable::CallableImplementation,
    declaration::{FnDecl, module::ModuleDecl, package::DeclarationPackage},
    scalar::BuiltinType,
    ty::Ty,
};
use std::{env, error::Error, process::ExitCode};

const PACKAGE: &str = "acme-game";

type ExampleResult<T> = Result<T, Box<dyn Error>>;

fn declaration(path: &[&str], name: &str) -> ExampleResult<DefinitionMetadata<ModuleDecl>> {
    let context = DefinitionContext::new()?;
    let mut module = ModuleDecl::new(ModuleIdentity {
        package: PackageId(PACKAGE.into()),
        path: path.iter().map(|part| (*part).into()).collect(),
    });
    let owner = context.intern_root(&module.identity)?;
    let function = context.intern_child(owner, DefinitionKind::Function, name, 0)?;
    module.functions.push(FnDecl {
        name: name.into(),
        implementation: CallableImplementation::Native(function),
        generic_params: vec![],
        bounds: vec![],
        method_policy: Default::default(),
        host_policy: None,
        params: vec![],
        return_type: Ty::Builtin(BuiltinType::I32),
    });
    let definitions = module.collect_definitions(&context)?;
    Ok(DefinitionMetadata::checked(
        definitions,
        module,
        &Default::default(),
    )?)
}

fn number() -> ExampleResult<DefinitionMetadata<ModuleDecl>> {
    declaration(&["api"], "number")
}

fn retained() -> ExampleResult<DefinitionMetadata<ModuleDecl>> {
    declaration(&[], "retained")
}

fn verify_no_export() -> ExampleResult<()> {
    let mut builder = KagariEngine::builder()?;
    let declaration = number()?;
    let owner = declaration.records().identity.clone();
    let mut module =
        ModuleBuilder::from_declaration(declaration, builder.declarations(), Default::default())?;
    let number = module.declared_function("number")?;
    module.bind(number, |_: &mut NativeContext<'_>, (): ()| Ok(42_i32))?;
    builder.install(module.finish()?)?;

    let client = SourceFile::new(
        "mem://declaration-export/client.kgr",
        include_str!("../tests/fixtures/declaration_export/number.kgr"),
    );
    let mut scope = ModuleScope::default();
    scope
        .packages
        .dependency_aliases
        .insert("game".into(), owner.package.clone());
    scope.dependencies.insert(owner);
    builder.import_environment(ImportEnvironment {
        modules: [(client.module_identity().clone(), scope)].into(),
    });
    builder
        .build()?
        .compile_to_program(client, Default::default())?;
    Ok(())
}

fn run() -> ExampleResult<()> {
    let usage = "usage: export_declarations <initial|rootless|remove|invalid> [path/to/Kagari.toml]\n       export_declarations verify-no-export";
    let mut args = env::args_os().skip(1);
    let mode = args.next().ok_or(usage)?;
    let manifest = args.next();
    if args.next().is_some() {
        return Err(usage.into());
    }
    if mode == "verify-no-export" && manifest.is_none() {
        return verify_no_export();
    }

    let modules = match mode.to_str() {
        Some("initial") => vec![retained()?, number()?],
        Some("rootless") => vec![number()?],
        Some("remove") => vec![retained()?],
        Some("invalid") => {
            let api = number()?;
            vec![api.clone(), api]
        }
        _ => return Err(usage.into()),
    };
    let packages = [DeclarationPackage::new(
        PackageId(PACKAGE.into()),
        [],
        modules.iter(),
    )];
    let manifest_path = manifest.unwrap_or_else(|| MANIFEST_NAME.into());
    export_project_declarations(&packages, manifest_path)?;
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
