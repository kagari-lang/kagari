//! Generate a lookup table on stdout from a small package on disk.
//! Run with `cargo run -p kagari-reflect --example routes`.

use kagari_base::cancellation::CancellationToken;
use kagari_package::{filesystem::FilesystemSources, project::ProjectInputs};
use kagari_reflect::Declarations;
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::SourceDatabase;
use std::{collections::BTreeMap, error::Error, fmt::Write, num::NonZeroUsize, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let cancel = CancellationToken::default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/routes");
    let mut files = FilesystemSources::new(&root)?;
    files.collect_parses();
    let inputs = ProjectInputs::load(&files, "", &Default::default(), &cancel)?;
    let program = &inputs.programs()[""];
    let sources = program.source_snapshot(&mut SourceDatabase::default(), &cancel)?;
    let package = program.root().family.package_id();
    let mut db = SemanticDb::default();
    db.configure_batch(NonZeroUsize::MIN, files.take_parses());
    let project = db.snapshot(sources, &cancel)?;
    let declarations = Declarations::for_package(&project, &package, &cancel)?;
    let output = generate(&declarations, &cancel)?;
    print!("{output}");
    Ok(())
}

fn generate(
    declarations: &Declarations<'_>,
    cancel: &CancellationToken,
) -> Result<String, Box<dyn Error>> {
    let mut handlers = BTreeMap::new();
    for function in declarations.functions() {
        cancel.check().map_err(|_| "generation cancelled")?;
        let Some(attr) = function.attributes().one("rpc::handler")? else {
            continue;
        };
        let id = attr.require::<u32>("id")?;
        let auth = attr.require::<bool>("auth")?;
        let arity = function.parameters().len();
        if handlers.insert(id, (arity, auth)).is_some() {
            return Err(format!("duplicate handler {id} at {:?}", attr.span()).into());
        }
    }

    // Only numeric and boolean literals are emitted. The framework chooses
    // the output format and validates uniqueness before publishing anything.
    let mut output =
        String::from("pub fn route_info(id: u32) -> Option<(u64, bool)> {\n    match id {\n");
    for (id, (arity, auth)) in handlers {
        cancel.check().map_err(|_| "generation cancelled")?;
        writeln!(output, "        {id}u32 => Some(({arity}u64, {auth})),")?;
    }
    cancel.check().map_err(|_| "generation cancelled")?;
    output.push_str("        _ => None,\n    }\n}\n");
    Ok(output)
}
