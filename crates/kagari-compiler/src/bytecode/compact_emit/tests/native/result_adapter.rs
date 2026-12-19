use super::function_index;
use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{CompactProgram, contract::Row},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Operands, ResultSlot},
};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    ids::FunctionRef,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::ty::{NominalTy, Ty};
use std::assert_matches;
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
        let input = CheckedCompilation::from_exact_provider_evidence(
            &checked,
            [(&owner, &provider)],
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
    let row = imported.result_adapter.unwrap();
    let (supplier, table) = program.dispatch(row).unwrap();
    assert_eq!(supplier, &root.identity);
    assert_eq!(table.receiver, receiver);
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
    assert_eq!(Ty::interface(table.view.clone()), imported.signature.result);
}

#[test]
fn native_result_adapter_requires_a_real_row_of_the_declared_view() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let mut product = fixture.product.program().clone();
    let substitute = structure(&fixture.factory, "Substitute");
    let root = &mut product.modules[product.root.index()];
    let alternative = root
        .vtables
        .iter()
        .position(|row| {
            row.definition()
                .is_some_and(|table| table.receiver == substitute)
        })
        .unwrap();
    let row = Row::new(product.root, alternative);
    root.native_imports[fixture.import as usize].result_adapter = Some(row);
    // Only installation knows the actual supplier output.
    let alternative = verify(&product, &cancel).unwrap();
    assert_eq!(
        alternative.program().dispatch(row).unwrap().1.receiver,
        substitute
    );
    let root = &mut product.modules[product.root.index()];
    root.native_imports[fixture.import as usize].result_adapter =
        Some(Row::new(product.root, root.vtables.len()));
    assert_matches!(
        VerifiedCompactProgram::new(product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "expected dispatch definition",
            ..
        }
    );
}

#[test]
fn native_result_adapter_does_not_allow_a_concrete_destination() {
    let cancel = CancellationToken::default();
    let fixture = Fixture::new(&cancel);
    let mut product = fixture.product.program().clone();
    product.functions[fixture.body.index()].refs[fixture.dst as usize] =
        SlotType::Value(structure(&fixture.factory, "Reading"));
    assert_matches!(
        verify(&product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "local operand exact type",
            ..
        }
    );
}
