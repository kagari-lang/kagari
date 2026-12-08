use super::function_index;
use crate::{
    bytecode::compact_emit::emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::compact::{
    program::{CompactProgram, SlotType},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{Opcode, Operands},
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry, bridges::ProtocolHelper},
    ids::FunctionRef,
    native_import::callables::{NativeCallableApplication, NativeCallableOrigin},
    updates::{BodyClassification, CallRequirement, NativeWitness},
};
use kagari_sema::{compile_input::native::checked_native_signature, db::SemanticDb};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    callable::Signature,
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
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
                            Some("cmp" | "option" | "ops" | "default")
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
            callable_requirements: vec![NativeCallableRequirement {
                receiver: signature.generic_params[0].as_type(),
                ..requirement()
            }],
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
    let identity = ConcreteFunctionIdentity {
        declaration: DefinitionId::root(module.identity.clone()).unwrap(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                protocol: Protocol::PartialEq,
                receiver: required.receiver.clone(),
                interface: None,
            })
            .into(),
        ),
    };
    let signature = Signature {
        params: vec![required.receiver.clone(); 2],
        result: Ty::builtin(BuiltinType::Bool),
    };
    assert_eq!(
        import.callables,
        [NativeCallableApplication {
            origin: NativeCallableOrigin::ProtocolAdapter,
            requirement: required,
            instance: identity.clone(),
            implementation: CallableImplementation::Script,
            signature: signature.clone(),
            effects: EffectSet::native_call(),
        }]
    );
    let (slot, body) = program
        .functions
        .iter()
        .enumerate()
        .find(|(_, body)| body.identity == identity)
        .unwrap();
    assert_eq!(body.signature, signature);
    assert!(
        verified
            .instructions(FunctionRef::new(slot))
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::EqI32)
    );
    let record = program
        .update_evidence
        .bodies
        .iter()
        .find(|body| body.requirement.origin == identity)
        .unwrap();
    assert_eq!(
        record.classification,
        BodyClassification::IntrinsicAdapter(identity.clone())
    );
    assert!(record.captures.is_empty());
    assert!(
        !program
            .update_evidence
            .targets
            .iter()
            .any(|target| target.body == identity)
    );
    assert!(
        !program
            .update_evidence
            .sources
            .iter()
            .any(|source| source.bodies.contains(&identity))
    );
    let witness = CallRequirement::Native(Box::new(NativeWitness::new(
        &module.identity,
        import.clone(),
    )));
    let run = &verified.function(run).unwrap().identity;
    assert!(
        program.update_evidence.bodies.iter().any(
            |body| &body.requirement.origin == run && body.requirement.calls.contains(&witness)
        )
    );
}

#[test]
fn native_protocol_helper_rejects_a_forged_key_before_target_lookup() {
    let cancel = CancellationToken::default();
    let mut program = compile(&cancel);
    let module = &mut program.modules[program.root.index()];
    let import = module
        .native_imports
        .iter_mut()
        .find(|import| !import.callables.is_empty())
        .unwrap();
    let original = import.clone();
    import.callables[0].instance.generated = Some(
        GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            protocol: Protocol::PartialEq,
            receiver: Ty::builtin(BuiltinType::U32),
            interface: None,
        })
        .into(),
    );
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
    {
        if let CallRequirement::Native(witness) = call
            && witness.importer == module.identity
            && witness.import == original
        {
            witness.import = import.clone();
        }
    }
    assert_eq!(
        verify(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native import differs from declaration")
    );
}

#[test]
fn native_protocol_helper_requires_its_exact_executable_body() {
    let cancel = CancellationToken::default();
    let mut program = compile(&cancel);
    let slot = helper_slot(&program);
    let removed = program.functions.remove(slot);
    program
        .update_evidence
        .bodies
        .retain(|body| body.requirement.origin != removed.identity);
    for target in &mut program.update_evidence.targets {
        if target.function.index() > slot {
            target.function = FunctionRef::new(target.function.index() - 1);
        }
    }
    assert_eq!(
        verify(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native callback executable target")
    );
}

#[test]
fn native_protocol_helper_requires_its_exact_signature() {
    let cancel = CancellationToken::default();
    let mut program = compile(&cancel);
    let slot = helper_slot(&program);
    let body = &mut program.functions[slot];
    // An extra reference parameter changes the ABI without invalidating the
    // helper's scalar equality instruction or return.
    let extra = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    body.signature.params.push(extra.clone());
    body.refs.push(SlotType::Value(extra));
    assert_eq!(
        verify(program, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native callback executable target")
    );
}

fn helper_slot(program: &CompactProgram) -> usize {
    let identity = &program.modules[program.root.index()]
        .native_imports
        .iter()
        .find_map(|import| import.callables.first())
        .unwrap()
        .instance;
    program
        .functions
        .iter()
        .position(|body| &body.identity == identity)
        .unwrap()
}
