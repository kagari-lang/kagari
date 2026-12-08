use super::{checked, insert, stripped};
use crate::source::program::lower_program_with_demands;
use crate::tests::common::compilation;
use kagari_base::identity::references::DefinitionReferenceError;
use kagari_bytecode::{
    compact::verify::{VerifiedCompactProgram, VerifyError},
    program::ModuleRef,
};
use kagari_exec::exec_types::named::correspondence::validate_inventory;
use kagari_source::source_database::SourceDatabase;

const TYPES: &str = "pub trait Tag {} pub struct Token {}";
const PROVIDER: &str = "use pkg::types::{Tag, Token}; impl Tag for Token {}";

#[test]
fn linked_proofs_use_each_modules_dependency_visibility() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "types", TYPES);
    insert(&mut sources, "provider", PROVIDER);
    insert(
        &mut sources,
        "consumer",
        "use pkg::types::{Tag, Token}; use pkg::provider; pub trait Read { type Item: Tag; } impl Read for i32 { type Item = Token; } pub fn answer() -> i32 { 42 }",
    );
    let root = insert(
        &mut sources,
        "root",
        "use pkg::consumer; use pkg::provider; fn main() -> i32 { consumer::answer() }",
    );
    let mir = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &Default::default(),
        None,
    )
    .unwrap();
    let cancel = Default::default();
    let mut program = stripped(&mir, &cancel).program().clone();
    let consumer = program
        .modules
        .iter()
        .position(|module| module.identity.path_eq(&["consumer"]))
        .unwrap();
    let provider = program
        .modules
        .iter()
        .position(|module| module.identity.path_eq(&["provider"]))
        .unwrap();
    // Source lowering carries a package-wide lookup closure. This executable
    // graph fixture narrows it to the explicit dependency edges under test.
    // A scalar receiver avoids seeding an unrelated consumer layout in suppliers.
    let identities = program
        .modules
        .iter()
        .map(|module| module.identity.clone())
        .collect::<Vec<_>>();
    for module in &mut program.modules {
        let name = module.identity.segment(0);
        module.dependencies.retain(|dependency| {
            let identity = &identities[dependency.index()];
            identity.package().as_str() != "pkg"
                || match name {
                    Some("root") => {
                        ["consumer", "provider", "types"].contains(&identity.segment(0).unwrap())
                    }
                    Some("consumer") => {
                        ["provider", "types"].contains(&identity.segment(0).unwrap())
                    }
                    Some("provider") => identity.path_eq(&["types"]),
                    _ => false,
                }
        });
    }
    VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    // The root can still see the provider, but that must not satisfy the
    // consumer's associated-output bound after its own dependency is removed.
    let mut hidden = program.clone();
    hidden.modules[consumer]
        .dependencies
        .retain(|module| module.index() != provider);
    let result = VerifiedCompactProgram::new(hidden, &cancel);
    assert!(
        matches!(
            result,
            Err(VerifyError::InvalidProduct(
                "associated implementation output bounds"
            ))
        ),
        "{result:?}"
    );

    // Add an independently named, otherwise equivalent implementation in a root
    // sibling. Although the consumer cannot see it, the root must reject two
    // competing authored headers even before any method requires their proof.
    let mut sibling = SourceDatabase::default();
    insert(&mut sibling, "types", TYPES);
    let sibling_root = insert(&mut sibling, "competing", PROVIDER);
    let mir = lower_program_with_demands(
        &compilation(&checked(&sibling, sibling_root)),
        &Default::default(),
        None,
    )
    .unwrap();
    let verified = stripped(&mir, &cancel);
    let sibling = verified.program();
    let mut competing = sibling.modules[sibling.root.index()].clone();
    assert!(competing.vtables.is_empty(), "proof-only implementation");
    competing.dependencies = competing
        .dependencies
        .iter()
        .map(|reference| {
            let module = &sibling.modules[reference.index()];
            let index = program
                .modules
                .iter()
                .position(|entry| entry.identity == module.identity)
                .unwrap();
            ModuleRef::new(index)
        })
        .collect();
    let id = &competing.identity;
    if let Some(namespace) = sibling.exports.namespaces.get(id) {
        program
            .exports
            .namespaces
            .insert(id.clone(), namespace.clone());
    }
    program.update_evidence.sources.extend(
        sibling
            .update_evidence
            .sources
            .iter()
            .filter(|source| source.declaration.module() == id)
            .cloned(),
    );
    let reference = sibling.source_manifest.as_ref().unwrap();
    let manifest = program.source_manifest.as_mut().unwrap();
    for anchor in reference
        .declarations
        .iter()
        .filter(|anchor| anchor.declaration.module() == id)
    {
        let mut authored = anchor.clone();
        authored.document = u32::try_from(manifest.documents.len()).unwrap();
        manifest
            .documents
            .push(reference.documents[anchor.document as usize].clone());
        manifest.declarations.push(authored);
    }
    let competing_slot = ModuleRef::new(program.modules.len());
    program.modules[program.root.index()]
        .dependencies
        .push(competing_slot);
    program.modules.push(competing);
    program.update_evidence.source_manifest = program.source_manifest.clone();
    let declarations = program
        .modules
        .iter()
        .flat_map(|module| &module.contract.named_declarations);
    assert_eq!(
        validate_inventory(declarations, &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    let result = VerifiedCompactProgram::new(program, &cancel);
    assert!(
        matches!(
            result,
            Err(VerifyError::InvalidProduct("definition references"))
        ),
        "{result:?}"
    );
}
