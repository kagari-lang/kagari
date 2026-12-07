use super::{bytecode, checked, insert};
use crate::source::program::lower_program_with_demands;
use crate::tests::common::compilation;
use kagari_base::identity::definition::DefinitionId;
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_bytecode::{
    program::{ModuleRef, verify_program},
    verifier::BytecodeVerificationError,
};
use kagari_exec::exec_types::PublicItem;
use kagari_source::source_database::SourceDatabase;

#[test]
fn linked_proofs_use_each_modules_dependency_visibility() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "types",
        "pub trait Tag {} pub struct Token {}",
    );
    insert(
        &mut sources,
        "provider",
        "use pkg::types::{Tag, Token}; impl Tag for Token {}",
    );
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
    let mut program = bytecode(&mir);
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
    verify_program(&program, &Default::default()).unwrap();

    // The root can still see the provider, but that must not satisfy the
    // consumer's associated-output bound after its own dependency is removed.
    let mut hidden = program.clone();
    hidden.modules[consumer]
        .dependencies
        .retain(|module| module.index() != provider);
    let result = verify_program(&hidden, &Default::default());
    assert!(
        matches!(
            result,
            Err(BytecodeVerificationError::InvalidHostInterface(_))
        ),
        "{result:?}"
    );

    // Add an independently named, otherwise equivalent implementation in a root
    // sibling. Although the consumer cannot see it, the root must reject two
    // competing authored headers even before any method requires their proof.
    let mut competing = program.modules[provider].clone();
    competing.identity = ModuleIdentity::new("pkg", ["competing"]).unwrap();
    let owner = DefinitionId::root(competing.identity.clone()).unwrap();
    for item in &mut competing.public_items {
        let PublicItem::InterfaceTable(table) = item else {
            continue;
        };
        let original = table.key.authored().unwrap().clone();
        let declaration = owner.child(DefinitionKind::Impl, "", 0).unwrap();
        table.key = declaration.clone().into();
        for record in &mut competing.named_declarations {
            if record.declaration == original {
                record.declaration = declaration.clone();
            }
        }
        let mut source = program
            .update_evidence
            .sources
            .iter()
            .find(|source| source.declaration == original)
            .unwrap()
            .clone();
        source.declaration = declaration.clone();
        program.update_evidence.sources.push(source);

        for linked in &mut competing.interface_tables {
            if linked.key.authored() == Some(&original) {
                linked.key = declaration.clone().into();
            }
        }
    }
    let competing_slot = ModuleRef::new(program.modules.len());
    program.modules[program.root.index()]
        .dependencies
        .push(competing_slot);
    program.modules.push(competing);
    // This source-free sibling has no authored document anchor.
    program.update_evidence.source_manifest = None;
    crate::tests::common::project_bytecode(&mut program);
    assert!(matches!(
        verify_program(&program, &Default::default()),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    ));
}
