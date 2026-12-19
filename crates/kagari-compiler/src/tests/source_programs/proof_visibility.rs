use super::{checked, insert, stripped};
use crate::source::program::lower_program_with_demands;
use crate::tests::common::compilation;
use kagari_bytecode::{program::ModuleRef, verify::VerifiedCompactProgram};
use kagari_source::source_database::SourceDatabase;

const TYPES: &str = "pub trait Tag {} pub struct Token {}";
const PROVIDER: &str = "use pkg::types::{Tag, Token}; impl Tag for Token {}";

#[test]
fn unused_associated_bounds_do_not_require_executable_dependencies() {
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

    // No operand references the provider.
    let mut hidden = program.clone();
    hidden.modules[consumer]
        .dependencies
        .retain(|module| module.index() != provider);
    VerifiedCompactProgram::new(hidden, &cancel).unwrap();

    // Independent siblings may contain overlapping unused source headers.
    // Neither introduces a dispatch row or affects the caller's selection.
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
    // The sibling contributes only a module. Its own self export, if
    // present, is local to the other graph and is not imported here.
    competing.exports.clear();
    let competing_slot = ModuleRef::new(program.modules.len());
    program.modules[program.root.index()]
        .dependencies
        .push(competing_slot);
    program.modules.push(competing);
    VerifiedCompactProgram::new(program, &cancel).unwrap();
}
