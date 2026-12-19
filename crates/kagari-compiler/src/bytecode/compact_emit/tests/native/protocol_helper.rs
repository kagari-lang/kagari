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
    program::{CompactProgram, CompactTarget, contract::BodyRole},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Opcode, Operands},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    ids::FunctionRef,
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    callable::Signature,
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::assert_matches;
use std::sync::Arc;

fn requirement() -> NativeCallableRequirement {
    let declaration = Protocol::PartialEq.definition();
    let member = declaration.child(DefinitionKind::Method, "eq", 0).unwrap();
    NativeCallableRequirement {
        receiver: Ty::builtin(BuiltinType::I32),
        interface: NominalTy {
            declaration,
            arguments: vec![],
            associated_types: Default::default(),
        },
        member,
        arguments: vec![],
    }
}

fn compile(cancel: &CancellationToken) -> CompactProgram {
    let file = Arc::new(SourceFile::new(
        "compact-native-protocol-helper.kgr",
        include_str!("../../../../../tests/fixtures/compact-native-protocol-helper.kgr"),
    ));
    let root = file.id();
    let owner = file.module_identity().clone();
    let declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Function, "check", 0)
        .unwrap();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root
                    || module.package().as_str() == "kagari-core"
                        && matches!(
                            module.segment(0),
                            Some("cmp" | "default" | "iter" | "ops" | "option")
                        ))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let signature = checked_native_signature(snapshot.module(root).unwrap(), &declaration, cancel)
        .unwrap()
        .signature;
    let provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![NativeDeclaration {
            declaration: declaration.clone(),
            callable_requirements: vec![requirement()],
            function: FnDecl {
                signature,
                implementation: CallableImplementation::Native(declaration),
                host_policy: None,
                method_policy: Default::default(),
            },

            concrete_result: None,
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    emit(&mir, cancel).unwrap()
}

fn verify(
    program: CompactProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, VerifyError> {
    let bytes = wire::encode(&program, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel)
}

#[test]
fn native_protocol_helper_roundtrips_as_an_exact_non_named_body() {
    let cancel = CancellationToken::default();
    let verified = verify(compile(&cancel), &cancel).unwrap();
    let program = verified.program();
    let run = FunctionRef::new(function_index(&program.functions, "run"));
    let import = verified
        .instructions(run)
        .unwrap()
        .iter()
        .find_map(|instruction| match instruction.operands {
            Operands::CallNative { import, .. } => verified.native_import(run, import),
            _ => None,
        })
        .unwrap();
    let module = &program.modules[program.root.index()];
    let required = requirement();
    let [CompactTarget::Function(helper)] = import.callbacks.as_slice() else {
        panic!("one script callback")
    };
    let body = verified.function(*helper).unwrap();
    assert_eq!(body.role, BodyRole::Helper);
    assert_eq!(body.identity.module(), &module.identity);
    assert_eq!(
        body.signature,
        Signature {
            params: vec![required.receiver.clone(); 2],
            result: Ty::builtin(BuiltinType::Bool)
        }
    );
    assert!(
        verified
            .instructions(*helper)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::EqI32)
    );
    let mut dangling = program.clone();
    let callback = dangling.modules[program.root.index()]
        .native_imports
        .iter_mut()
        .find_map(|i| i.callbacks.first_mut())
        .unwrap();
    *callback = CompactTarget::Function(FunctionRef::new(program.functions.len()));
    assert_matches!(
        VerifiedCompactProgram::new(dangling, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "direct call target index",
            ..
        }
    );
}
