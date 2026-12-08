use super::function_index;
use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    compact::{
        program::{CompactModule, CompactProgram, SlotType},
        verify::{VerifiedCompactProgram, VerifyError},
        wire,
        word::{Operands, ResultSlot},
    },
    program::ModuleRef,
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    exec_types::InterfaceTableApplication,
    ids::FunctionRef,
    native_import::result::NativeResultAdapter,
    updates::{CallRequirement, NativeWitness},
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::ty::{NominalTy, Ty};
use std::sync::Arc;

struct Fixture {
    product: VerifiedCompactProgram,
    factory: DefinitionId,
    body: FunctionRef,
    import: u32,
    dst: u32,
}

impl Fixture {
    fn new(cancel: &CancellationToken) -> Self {
        let file = Arc::new(SourceFile::new(
            "compact-native-result.kgr",
            include_str!("../../../../../tests/fixtures/compact-native-result.kgr"),
        ));
        let caller = file.id();
        let owner = file.module_identity().clone();
        let factory = DefinitionId::root(owner.clone()).unwrap();
        let snapshot = SemanticDb::default()
            .snapshot(SourceSnapshot::single_file(file), cancel)
            .unwrap();
        let declaration = factory
            .child(DefinitionKind::Function, "produce", 0)
            .unwrap();
        let signature =
            checked_native_signature(snapshot.module(caller).unwrap(), &declaration, cancel)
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
                concrete_result: Some(structure(&factory, "Reading")),
            }],
            native_storage: vec![],
            host_schemas: vec![],
            host_fields: vec![],
        };
        let checked = snapshot.check_program(caller, cancel).unwrap();
        let input = CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&owner, &provider)],
            cancel,
        )
        .unwrap();
        let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
        let product = verify(&emit(&mir, cancel).unwrap(), cancel).unwrap();
        let body = FunctionRef::new(function_index(&product.program().functions, "run"));
        let (import, dst) = product
            .instructions(body)
            .unwrap()
            .iter()
            .find_map(|site| match site.operands {
                Operands::CallNative {
                    import,
                    result: ResultSlot::Ref(dst),
                    ..
                } => Some((import, dst)),
                _ => None,
            })
            .unwrap();
        Self {
            product,
            factory,
            body,
            import,
            dst,
        }
    }
}

fn structure(owner: &DefinitionId, name: &str) -> Ty {
    Ty::structure(NominalTy {
        declaration: owner.child(DefinitionKind::Struct, name, 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    })
}

fn application(owner: &DefinitionId, occurrence: u32) -> InterfaceTableApplication {
    InterfaceTableApplication {
        key: owner
            .child(DefinitionKind::Impl, "", occurrence)
            .unwrap()
            .into(),
        arguments: vec![],
    }
}

fn verify(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, VerifyError> {
    let bytes = wire::encode(program, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel)
}

#[test]
fn native_result_adapter_keeps_the_adapted_destination_and_exact_owner() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let program = fixture.product.program();
    let imported = fixture
        .product
        .native_import(fixture.body, fixture.import)
        .unwrap();
    let root = &program.modules[program.root.index()];

    let receiver = structure(&fixture.factory, "Reading");
    let application = application(&fixture.factory, 0);
    assert_eq!(
        imported.result_adapter,
        Some(NativeResultAdapter {
            receiver,
            implementation: application.clone(),
        })
    );
    assert!(
        root.vtables
            .iter()
            .any(|table| table.application == application)
    );
    let interface = Ty::interface(NominalTy {
        declaration: fixture
            .factory
            .child(DefinitionKind::Trait, "Readout", 0)
            .unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    assert_eq!(imported.signature.result, interface);
    let body = fixture.product.function(fixture.body).unwrap();
    assert_eq!(body.refs[fixture.dst as usize], SlotType::Value(interface));
    let witness = CallRequirement::Native(Box::new(NativeWitness::new(
        &root.identity,
        imported.clone(),
    )));
    assert!(program.update_evidence.bodies.iter().any(|record| {
        record.requirement.origin == body.identity && record.requirement.calls.contains(&witness)
    }));
}

#[test]
fn native_result_adapter_rejects_a_different_valid_construction_of_the_same_interface() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let mut product = fixture.product.program().clone();
    let implementation = application(&fixture.factory, 1);
    assert!(
        product.modules[product.root.index()]
            .vtables
            .iter()
            .any(|table| table.application == implementation)
    );
    let importer = &mut product.modules[product.root.index()];
    let import = &mut importer.native_imports[fixture.import as usize];
    let original = import.clone();
    import.result_adapter = Some(NativeResultAdapter {
        receiver: structure(&fixture.factory, "Substitute"),
        implementation,
    });
    let evidence = &mut product.update_evidence;
    for call in evidence
        .bodies
        .iter_mut()
        .flat_map(|body| &mut body.requirement.calls)
        .chain(
            evidence
                .sources
                .iter_mut()
                .flat_map(|source| &mut source.calls),
        )
        .chain(&mut evidence.selections)
    {
        if let CallRequirement::Native(witness) = call
            && witness.importer == importer.identity
            && witness.import == original
        {
            witness.import = import.clone();
        }
    }
    assert_eq!(
        verify(&product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native import differs from declaration")
    );
}

#[test]
fn native_result_adapter_requires_the_constructed_table_in_its_owner() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let mut product = fixture.product.program().clone();
    let owner = product.root;
    let importer = ModuleRef::new(product.modules.len());
    product.modules.push(CompactModule {
        identity: ModuleIdentity::single_file("client.kgr"),
        dependencies: vec![owner],
        contract: Default::default(),
        external_types: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![
            fixture
                .product
                .native_import(fixture.body, fixture.import)
                .unwrap()
                .clone(),
        ],
        host_fields: vec![],
    });
    product.root = importer;
    product.exports = Default::default();
    verify(&product, &cancel).unwrap();

    let implementation = application(&fixture.factory, 0);
    let tables = &mut product.modules[owner.index()].vtables;
    let table = tables
        .iter()
        .position(|table| table.application == implementation)
        .unwrap();
    let misplaced = tables.remove(table);
    product.modules[product.root.index()]
        .vtables
        .push(misplaced);
    assert_eq!(
        verify(&product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("missing native result adapter vtable")
    );
}

#[test]
fn native_result_adapter_does_not_allow_a_concrete_destination() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let mut product = fixture.product.program().clone();
    product.functions[fixture.body.index()].refs[fixture.dst as usize] =
        SlotType::Value(structure(&fixture.factory, "Reading"));
    assert_eq!(
        verify(&product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("local operand exact type")
    );
}
