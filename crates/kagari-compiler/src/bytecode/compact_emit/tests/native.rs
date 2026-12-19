mod protocol_helper;
mod result_adapter;

use super::source::function_index;
use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::CompactTarget, verify::VerifiedCompactProgram, wire, word::Operands,
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    effects::EffectSet,
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
};
use kagari_mir::instruction::{CallTarget, Instruction};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::sync::Arc;

#[test]
fn closed_native_callback_survives_compact_wire() {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(
        "compact-native-callback.kgr",
        include_str!("../../../../tests/fixtures/compact-native-callback.kgr"),
    ));
    let file_id = file.id();
    let owner = file.module_identity().clone();
    let root = DefinitionId::root(owner.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "apply", 0).unwrap();

    let interface = root.child(DefinitionKind::Trait, "Transform", 0).unwrap();
    let member = interface.child(DefinitionKind::Method, "step", 0).unwrap();
    let implementation = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), &cancel)
        .unwrap();
    let signature =
        checked_native_signature(snapshot.module(file_id).unwrap(), &declaration, &cancel)
            .unwrap()
            .signature;
    let requirement = NativeCallableRequirement {
        receiver: signature.params[0].ty.clone(),
        interface: NominalTy {
            declaration: interface,
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    };
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: declaration.clone(),
            function: FnDecl {
                signature,
                implementation: CallableImplementation::Native(declaration.clone()),
                host_policy: None,
                method_policy: Default::default(),
            },
            callable_requirements: vec![requirement.clone()],
            concrete_result: None,
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let checked = snapshot.check_program(file_id, &cancel).unwrap();
    let input =
        CheckedCompilation::from_exact_provider_evidence(&checked, [(&owner, &provider)], &cancel)
            .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let draft = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&draft, &cancel).unwrap();
    let verified =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    let program = verified.program();
    let run = FunctionRef::new(function_index(&program.functions, "run"));
    let index = verified
        .instructions(run)
        .unwrap()
        .iter()
        .find_map(|site| match site.operands {
            Operands::CallNative { import, .. } => Some(import),
            _ => None,
        })
        .unwrap();
    let native = verified.native_import(run, index).unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let input_ty = Ty::structure(NominalTy {
        declaration: root.child(DefinitionKind::Struct, "Input", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let callback = NativeCallableApplication {
        origin: NativeCallableOrigin::Implementation,
        requirement: NativeCallableRequirement {
            receiver: input_ty.clone(),
            ..requirement
        },
        instance: ConcreteFunctionIdentity {
            declaration: implementation
                .child(DefinitionKind::Method, "step", 0)
                .unwrap(),
            arguments: vec![],
            generated: None,
        },
        implementation: CallableImplementation::Script,
        signature: Signature {
            params: vec![input_ty.clone()],
            result: i32_ty,
        },
        effects: EffectSet::native_call(),
    };
    assert_eq!(native.instance.declaration, declaration);
    assert!(native.instance.arguments.is_empty());
    assert_eq!(native.signature.params, [input_ty]);
    let source = mir
        .modules()
        .iter()
        .flat_map(|m| &m.functions)
        .flat_map(|f| &f.blocks)
        .flat_map(|block| &block.instructions)
        .find_map(|op| match op {
            Instruction::Call {
                callee: CallTarget::Native(n),
                ..
            } if n.instance.declaration == declaration => Some(n),
            _ => None,
        })
        .unwrap();
    assert_eq!(source.callables.as_slice(), std::slice::from_ref(&callback));
    let [CompactTarget::Function(target)] = native.callbacks.as_slice() else {
        panic!("expected one script callback")
    };
    let target = verified.function(*target).unwrap();
    assert_eq!(target.signature, callback.signature);
    assert_eq!(target.identity.declaration.name(), Some("step"));
    assert_eq!(target.identity.module(), &owner);
}
