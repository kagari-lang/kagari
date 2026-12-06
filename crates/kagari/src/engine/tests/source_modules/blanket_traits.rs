use super::{compile, insert};
use crate::engine::tests::source_snapshots::standard_session;
use crate::{BytecodeArtifact, context::ExecutionContext, program::Program};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget},
    module::BytecodeFunction,
    program::{BytecodeProgram, ModuleRef},
};
use kagari_exec::exec_types::named::NamedContract;
use kagari_runtime::module::entry::ProgramEntry;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn direct_callee<'a>(
    program: &'a BytecodeProgram,
    caller_module: ModuleRef,
    caller: &BytecodeFunction,
    expected: &DefinitionId,
    arguments: &[Ty],
) -> (ModuleRef, &'a BytecodeFunction) {
    caller
        .instructions
        .iter()
        .find_map(|instruction| {
            let BytecodeInstruction::Call { callee, .. } = instruction else {
                return None;
            };
            let (module, function) = match callee {
                CallTarget::Function(function) => (caller_module, function),
                CallTarget::ModuleFunction { module, function } => (*module, function),
                _ => return None,
            };
            let function = &program.modules[module.index()].functions[function.index()];
            let identity = function.identity.as_ref()?;
            (&identity.declaration == expected && identity.arguments == arguments)
                .then_some((module, function))
        })
        .unwrap_or_else(|| {
            panic!(
                "{} did not call {expected:?} with {arguments:?}",
                caller.name
            )
        })
}

#[test]
fn conditional_blanket_methods_execute_for_concrete_and_open_callers() {
    let engine = standard_session();
    insert(
        &engine,
        "provider",
        include_str!("../../../../tests/fixtures/language/blanket_traits/provider.kgr"),
    );
    let root = insert(
        &engine,
        "caller",
        include_str!("../../../../tests/fixtures/language/blanket_traits/caller.kgr"),
    );
    let artifact = compile(&engine, root);
    let bytes = artifact.to_bytes().unwrap();
    let artifact = BytecodeArtifact::from_bytes(&bytes).unwrap();
    let program = &artifact.program;
    let provider = program
        .modules
        .iter()
        .find(|m| m.identity.path_eq(&["provider"]))
        .unwrap();
    let provider_root = DefinitionId::root(provider.identity.clone()).unwrap();
    let method = |trait_name, name| {
        let interface = provider_root
            .child(DefinitionKind::Trait, trait_name, 0)
            .unwrap();
        provider
            .named_declarations
            .iter()
            .find_map(|item| {
                let NamedContract::Implementation(header) = &item.contract else {
                    return None;
                };
                let Some(TyKind::Trait(applied)) = (header.trait_type).as_ref().map(Ty::kind)
                else {
                    return None;
                };
                if applied.declaration != interface {
                    return None;
                }
                Some(
                    item.declaration
                        .child(DefinitionKind::Method, name, 0)
                        .unwrap(),
                )
            })
            .unwrap()
    };
    let reverse = method("Reverse", "reverse");
    let forward = method("Forward", "forward");
    let caller = &program.modules[program.root.index()];
    let owner = DefinitionId::root(caller.identity.clone()).unwrap();
    let open = owner.child(DefinitionKind::Function, "open", 0).unwrap();
    let main = caller.functions.iter().find(|f| f.name == "main").unwrap();
    let destination = Ty::builtin(BuiltinType::I32);
    let tag = Ty::builtin(BuiltinType::Bool);
    let open_source = Ty::builtin(BuiltinType::U64);
    let (module, open) = direct_callee(
        program,
        program.root,
        main,
        &open,
        &[open_source.clone(), destination.clone()],
    );
    for (module, caller, source) in [
        (program.root, main, Ty::builtin(BuiltinType::I64)),
        (module, open, open_source),
    ] {
        let (module, body) = direct_callee(
            program,
            module,
            caller,
            &reverse,
            &[source.clone(), destination.clone(), tag.clone()],
        );
        direct_callee(program, module, body, &forward, &[source]);
    }
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(&loaded_program, Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32(),
        Some(42)
    );
}
