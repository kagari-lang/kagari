use std::sync::Arc;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    evidence::project_evidence, program::CompactProgram, verify::VerifiedCompactProgram, wire,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    exec_types::named::NamedContract,
    native_import::binding_id,
    updates::CallRequirement,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{declaration::FnSignatureCore, scalar::BuiltinType, ty::Ty};

use crate::{
    code::{Bindings, LinkError, StagedProgram},
    native::binding::{NativeBindings, NativeFault, NativeFn, NativeLinkFault, typed},
    vm::{RuntimeLimits, Value, Vm, native::NativeCtx},
};

use super::function;

const URI: &str = "compact-kernel-native-ownership.kgr";
const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-native-ownership.kgr");

struct Read<const VALUE: i32>;

impl<const VALUE: i32> NativeFn for Read<VALUE> {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        Ok(VALUE)
    }
}

fn read_declaration(owner: &ModuleIdentity) -> NativeDeclaration {
    let declaration = binding_id(owner, "read").unwrap();
    NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: "read".into(),
                params: vec![],
                generic_params: vec![],
                bounds: vec![],
                return_type: Ty::builtin(BuiltinType::I32),
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration,
        callable_requirements: vec![],
        concrete_result: None,
    }
}

fn compile(
    file: Arc<SourceFile>,
    declarations: [&NativeDeclaration; 2],
    cancel: &CancellationToken,
) -> CompactProgram {
    let root = file.id();
    let checked = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let providers = declarations.map(|declaration| ExecutableModule {
        identity: declaration.declaration.module().clone(),
        native_declarations: vec![declaration.clone()],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    });
    let evidence = providers
        .each_ref()
        .map(|provider| (&provider.identity, provider));
    let input =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, cancel)
            .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    compact_emit::emit(&mir, cancel).unwrap()
}

fn reference_provider_binding(
    program: &mut CompactProgram,
    foreign: &NativeDeclaration,
    cancel: &CancellationToken,
) {
    let CallableImplementation::Native(binding) = &foreign.function.implementation else {
        unreachable!();
    };
    let module = &mut program.modules[program.root.index()];
    let [declaration] = module.contract.native_declarations.as_mut_slice() else {
        panic!("expected one root native declaration");
    };
    assert_eq!(declaration.declaration, foreign.declaration);
    declaration.function.implementation = foreign.function.implementation.clone();
    let named = module
        .contract
        .named_declarations
        .iter_mut()
        .find(|record| record.declaration == foreign.declaration)
        .unwrap();
    named.contract = NamedContract::Function(foreign.function.clone());
    let import = module
        .native_imports
        .iter_mut()
        .find(|import| import.instance.declaration == foreign.declaration)
        .unwrap();
    import.binding = binding.clone();

    // Keep the offline artifact's executable and retained-call evidence in agreement.
    let evidence = &mut program.update_evidence;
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
            && witness.import.instance.declaration == foreign.declaration
        {
            witness.import.binding = binding.clone();
        }
    }
    project_evidence(program, cancel).unwrap();
}

#[test]
fn foreign_declaration_cannot_use_an_installed_providers_binding() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(URI, SOURCE));
    let owner = file.module_identity();
    let provider = read_declaration(&owner.child("provider").unwrap());
    let mut foreign = read_declaration(owner);
    let mut program = compile(file, [&provider, &foreign], &cancel);
    // Source admission requires self-bindings; exercise the independent offline verifier.
    foreign.function.implementation = CallableImplementation::Native(provider.declaration.clone());
    reference_provider_binding(&mut program, &foreign, &cancel);
    let bytes = wire::encode(&program, &cancel).unwrap();
    let program = wire::decode(&bytes, &cancel).unwrap();
    let verify = || VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();

    let mut native = NativeBindings::default();
    native
        .bind_operation(provider.clone(), typed::<Read<4>>())
        .unwrap();
    let bindings = |native| Bindings {
        native: Some(Arc::new(native)),
        ..Bindings::default()
    };
    assert_eq!(
        StagedProgram::link_with_bindings(verify(), bindings(native), &cancel).unwrap_err(),
        LinkError::NativeImport {
            declaration: foreign.declaration.clone(),
            source: NativeLinkFault::Missing,
        },
    );

    // The very same artifact links and selects distinct adapters when both
    // declarations are independently authorized, despite sharing a binding ID.
    let verified = verify();
    let run = function(&verified, "run").1;
    let mut native = NativeBindings::default();
    native.bind_operation(provider, typed::<Read<4>>()).unwrap();
    native.bind_operation(foreign, typed::<Read<2>>()).unwrap();
    let linked = StagedProgram::link_with_bindings(verified, bindings(native), &cancel).unwrap();
    let run = linked.bind_named(&run).unwrap();
    let mut vm = Vm::dedicated(linked.image, RuntimeLimits::default());
    assert!(matches!(
        vm.run_named(&run, &[], &cancel),
        Ok(Value::Scalar(42))
    ));
}
