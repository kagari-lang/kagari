use std::sync::Arc;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::compact::{verify::VerifiedCompactProgram, wire, word::Operands};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    ids::FunctionRef,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::ty::{NominalTy, Ty};

use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};

#[test]
fn foreign_native_result_request_materializes_once_in_the_authored_owner() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(
        "compact-foreign-result-table.kgr",
        include_str!("../../../../../tests/fixtures/compact-foreign-result-table.kgr"),
    ));
    let root = file.id();
    let owner = file.module_identity().child("factory").unwrap();
    let scope = DefinitionId::root(owner.clone()).unwrap();
    let declaration = scope.child(DefinitionKind::Function, "produce", 0).unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), &cancel)
        .unwrap();
    let signature = checked_native_signature(
        snapshot.module_by_identity(&owner).unwrap(),
        &declaration,
        &cancel,
    )
    .unwrap()
    .signature;
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: declaration.clone(),
            function: FnDecl {
                signature,
                implementation: CallableImplementation::Native(declaration),
                host_policy: None,
                method_policy: Default::default(),
            },
            callable_requirements: vec![],
            concrete_result: Some(Ty::structure(NominalTy {
                declaration: scope.child(DefinitionKind::Struct, "Reading", 0).unwrap(),
                arguments: vec![],
                associated_types: Default::default(),
            })),
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        &cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let importer = mir
        .modules()
        .iter()
        .find(|module| &module.identity == mir.root())
        .unwrap();
    assert!(
        importer
            .interface_instances
            .iter()
            .any(|app| app.key.module() == &owner)
    );
    let draft = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&draft, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let program = verified.program();
    let run = program
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("run"))
        .unwrap();
    let run = FunctionRef::new(run);
    let import = verified
        .instructions(run)
        .unwrap()
        .iter()
        .find_map(|op| match op.operands {
            Operands::CallNative { import, .. } => verified.native_import(run, import),
            _ => None,
        })
        .unwrap();
    let adapter = import.result_adapter.as_ref().unwrap();
    assert_ne!(
        adapter.implementation.key.module(),
        &program.modules[program.root.index()].identity
    );
    assert_eq!(adapter.implementation.key.module(), &owner);
    let owners: Vec<_> = program
        .modules
        .iter()
        .flat_map(|module| {
            module
                .vtables
                .iter()
                .filter(|table| table.application == adapter.implementation)
                .map(|_| &module.identity)
        })
        .collect();
    assert_eq!(owners, [&owner]);
}
