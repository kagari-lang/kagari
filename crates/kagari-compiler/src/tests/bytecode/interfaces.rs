use crate::tests::standard::capture;
use crate::tests::{
    bytecode::closed_artifact::assert_closed,
    common::{compilation, source_free_bytecode},
};
use crate::{
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
    tests::bytecode::*,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::instruction::ConstructionTarget as BytecodeConstruction;
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget as KagaribytecodeCallTarget, Slot},
    module::CallableTarget,
    program::{BytecodeProgram, verify_program},
};
use kagari_core_source::{CORE_PACKAGE_ID, packaged_modules};
use kagari_exec::{
    call_contracts::{
        construction::evidence::ConstructionSelection, interface::InterfaceCallContract,
    },
    declarations::applications::ApplicationValidator,
    exec_types::{
        PublicItem,
        applications::{validate_declarations, validate_types},
        trait_contract,
    },
    ids::FunctionRef,
};
use kagari_mir::instruction::ConstructionTarget as MirConstruction;
use kagari_mir::{
    instruction::{CallTarget, Instruction},
    program as mir_program,
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{GenericParam, Ty, TyKind, substitution::TypeTransformError},
};

fn script_target(target: CallableTarget) -> FunctionRef {
    let CallableTarget::Script(function) = target else {
        panic!("expected script slot")
    };
    function
}

#[test]
fn explicit_iterable_uses_ordinary_calls_and_exact_parent_links() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "advance.kgr",
            include_str!(
                "../../../tests/fixtures/language_foundation/erased-iterator-identity.kgr"
            )
            .into(),
            SourceLayer::Base,
        )
        .unwrap();
    let sources = sources.snapshot();
    let mut assembly = sources.assembly();
    let modules = ["cmp", "default", "iter", "ops", "option"];
    assembly.add_files(
        packaged_modules()
            .iter()
            .filter(|source| {
                modules
                    .iter()
                    .any(|name| source.module_identity().path_eq(&[name]))
            })
            .cloned(),
    );
    assembly.add_common_aliases(&[("core".into(), PackageId::new(CORE_PACKAGE_ID))].into());
    let snapshot = SemanticDb::default()
        .snapshot(assembly.finish(&cancel).unwrap(), &cancel)
        .unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_core_image_source(&checked, &[], &cancel).unwrap();

    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let bytecode = source_free_bytecode(&mir, &cancel);
    let program = bytecode.program();
    let root = &program.modules[program.root.index()];
    let instructions = |name| {
        &root
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap()
            .instructions
    };
    let dynamic = |name| {
        instructions(name)
            .iter()
            .filter_map(|instruction| match instruction {
                BytecodeInstruction::Call {
                    callee: KagaribytecodeCallTarget::InterfaceMethod { contract, .. },
                    ..
                } => Some((contract.interface.clone(), contract.method_slot)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let iterable = Protocol::Iterable.definition();
    let iterator = Protocol::Iterator.definition();
    let advance = dynamic("advance");
    assert!(matches!(advance.as_slice(), [(interface, 0)] if interface.declaration == iterator));
    assert!(
        instructions("advance").iter().any(|instruction| {
            let BytecodeInstruction::Call { callee, .. } = instruction else {
                return false;
            };
            let target = match callee {
                KagaribytecodeCallTarget::ModuleFunction { module, function } => {
                    &program.modules[module.index()].functions[function.index()]
                }
                KagaribytecodeCallTarget::Function(function) => &root.functions[function.index()],
                _ => return false,
            };
            target.identity.as_ref().is_some_and(|identity| {
                identity.declaration.module() == iterable.module()
                    && identity.declaration.name() == Some("iter")
            })
        }),
        "expected authored Iterable::iter call: {:?}",
        instructions("advance")
    );
    let from_source = dynamic("advance_source");
    let [(iter, 0), (next, 0)] = from_source.as_slice() else {
        panic!("expected Iterable::iter followed by Iterator::next: {from_source:?}");
    };
    for (interface, declaration) in [(iter, &iterable), (next, &iterator)] {
        assert_eq!(&interface.declaration, declaration);
        assert_eq!(interface.associated_types.len(), 1);
        let (member, item) = interface.associated_types.first_key_value().unwrap();
        assert_eq!(member.name(), Some("Item"));
        assert_eq!(*item, Ty::builtin(BuiltinType::I32));
    }
    assert!(instructions("advance_source").iter().any(|instruction| {
        matches!(instruction, BytecodeInstruction::UpcastInterface { source, target, .. }
            if source.declaration.name() == Some("CursorSource") && target == iter)
    }));
    assert!(
        root.interface_tables
            .iter()
            .flat_map(|table| &table.parents)
            .any(|parent| &parent.interface == iter)
    );

    assert_iterable_declaration_scope(program, &cancel);

    let maps = program
        .modules
        .iter()
        .flat_map(|module| &module.functions)
        .filter_map(|function| {
            let identity = function.identity.as_ref()?;
            (identity.declaration.name() == Some("map")).then_some(identity)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        maps.len(),
        2,
        "one application per receiver, including the erased cursor"
    );
    assert!(
        maps.iter()
            .all(|identity| identity.arguments.iter().all(Ty::is_concrete))
    );
    assert!(maps.iter().any(|identity| {
        matches!(identity.arguments[0].kind(), TyKind::Trait(interface) if interface.declaration == Protocol::Iterator.definition())
    }));
}

fn assert_iterable_declaration_scope(program: &BytecodeProgram, cancel: &CancellationToken) {
    let iterable = Protocol::Iterable.definition();
    let iterator = Protocol::Iterator.definition();
    let core = program
        .modules
        .iter()
        .find(|module| &module.identity == iterable.module())
        .unwrap();
    let lookup = |id: &DefinitionId| {
        trait_contract(
            &core.identity,
            &core.public_items,
            &core.trait_contracts,
            id,
        )
    };
    let validator = ApplicationValidator::new(cancel, lookup, |_| None);
    let contract = lookup(&iterable).unwrap();
    let result = &contract.methods[0].signature.return_type;
    let TyKind::Trait(mut declared) = result.clone().into_kind() else {
        panic!("expected an Iterator return type: {result:?}");
    };
    assert_eq!(declared.declaration, iterator);
    let (item, projection) = declared.associated_types.pop_first().unwrap();
    assert!(declared.associated_types.is_empty());
    assert_eq!(item.name(), Some("Item"));
    let TyKind::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = projection.into_kind()
    else {
        panic!("expected a symbolic Item binding");
    };
    assert_eq!(*receiver, Ty::self_type(iterable.clone()));
    assert_eq!(interface.declaration, iterable);
    assert_eq!(member.name(), Some("Item"));
    assert!(arguments.is_empty());
    assert_eq!(
        validate_types(&validator, [result], cancel),
        Err(TypeTransformError::InvalidContract)
    );

    let reject = |result| {
        let mut edited = contract.clone();
        edited.methods[0].signature.return_type = Ty::interface(result);
        assert_eq!(
            validate_declarations(
                &validator,
                &core.identity,
                &[PublicItem::Trait(edited)],
                &[],
                &[],
                &[],
                cancel
            ),
            Err(TypeTransformError::InvalidContract)
        );
    };
    // Even in a declaration, dynamic values require every output and the exact Self owner.
    reject(declared.clone());
    declared.associated_types.insert(
        item,
        Ty::new(TyKind::Projection {
            receiver: Box::new(Ty::self_type(iterator)),
            interface,
            member,
            arguments,
        }),
    );
    reject(declared);
}

#[test]
fn concrete_static_only_bound_keeps_construction_and_fixed_operation_evidence() {
    let program = common::bare_bytecode(include_str!(
        "../../../tests/fixtures/language_foundation/static-only-bound-evidence.kgr"
    ));
    let cancel = Default::default();
    let artifact = KbcArtifact::from_program(program, Default::default(), &cancel).unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    assert!(decoded.source.is_none());
    let verified = decoded.into_verified(&Default::default(), &cancel).unwrap();
    let program = verified.bytecode().program();
    assert_closed(program);
    let root = &program.modules[program.root.index()];
    assert!(root.functions.iter().any(|function| {
        function.identity.as_ref().is_some_and(|identity| {
            identity.declaration.name() == Some("apply")
                && identity.arguments == [Ty::builtin(BuiltinType::I32)]
        })
    }));

    for missing in 0..3 {
        let mut edited = program.clone();
        let call = bounded_consume(&mut edited);
        assert_eq!(call.operations.len(), 2);
        assert!(
            call.operations
                .iter()
                .any(|operation| operation.requirement.member.name() == Some("fixed"))
        );
        let [construction] = call.constructions.as_mut_slice() else {
            panic!("expected the Read construction, not a value of static-only Algorithms");
        };
        assert_eq!(
            construction.requirement.interface.declaration.name(),
            Some("Read")
        );
        let ConstructionSelection::Declared {
            operations,
            constructions,
            ..
        } = &mut construction.selection
        else {
            panic!("expected a declared Wrap<Value> implementation");
        };
        assert!(constructions.is_empty());
        let [fixed] = operations.as_slice() else {
            panic!("expected one nested fixed operation")
        };
        assert_eq!(fixed.requirement.member.name(), Some("fixed"));
        match missing {
            0 => call
                .operations
                .retain(|operation| operation.requirement.member.name() != Some("fixed")),
            1 => operations.clear(),
            _ => call.constructions.clear(),
        }
        assert!(matches!(
            verify_program(&edited, &cancel),
            Err(BytecodeVerificationError::InvalidHostInterface(_))
        ));
    }
}

fn bounded_consume(program: &mut BytecodeProgram) -> &mut InterfaceCallContract {
    program.modules[program.root.index()]
        .functions
        .iter_mut()
        .find(|function| function.name == "main")
        .unwrap()
        .instructions
        .iter_mut()
        .find_map(|instruction| match instruction {
            BytecodeInstruction::Call {
                callee: KagaribytecodeCallTarget::InterfaceMethod { contract, .. },
                ..
            } if contract.interface.declaration.name() == Some("Consume") => {
                Some(contract.as_mut())
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn applied_trait_bounds_change_public_abi_fingerprint() {
    let fingerprint = |argument: &str| {
        let module = common::bytecode_ok(&format!(
            "pub trait Echo<T> {{}} pub struct Bag<T: Echo<{argument}>> {{ val value: T }} fn main() {{}}"
        ));
        let bag = module.modules[module.root.index()]
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::Type(item) if item.name == "Bag" => Some(item),
                _ => None,
            })
            .unwrap();
        assert_eq!(bag.bounds[0].constraints[0].arguments.len(), 1);
        let artifact =
            KbcArtifact::from_program(module, ArtifactBuildOptions::default(), &Default::default())
                .unwrap();
        artifact
            .verification
            .public_abi_fingerprints
            .into_iter()
            .find(|item| item.name == "type:Bag")
            .unwrap()
            .fingerprint
    };
    assert_ne!(fingerprint("i32"), fingerprint("String"));
}

#[test]
fn applied_trait_bound_rejects_a_foreign_binder_before_loading() {
    let mut module = common::bytecode_ok(
        "pub trait Echo<T> {} pub struct Bag<T: Echo<T>> { val value: T } fn main() {}",
    );
    let bag = module.modules[module.root.index()]
        .public_items
        .iter_mut()
        .find_map(|item| match item {
            PublicItem::Type(item) if item.name == "Bag" => Some(item),
            _ => None,
        })
        .unwrap();
    let ty = &mut bag.bounds[0].constraints[0];
    let mut kind = ty.arguments[0].kind().clone();
    let TyKind::Parameter(GenericParam { owner, .. }) = &mut kind else {
        panic!("template argument");
    };
    *owner = (&ty.declaration).into();
    ty.arguments[0] = Ty::new(kind);
    assert!(matches!(
        verify_program(&module, &Default::default()),
        Err(BytecodeVerificationError::InvalidPublicAbi)
    ));
    assert!(matches!(
        KbcArtifact::from_program(module, ArtifactBuildOptions::default(), &Default::default()),
        Err(ArtifactValidationError::Bytecode(_))
    ));
}

#[test]
fn applied_trait_interface_table_preserves_method_contract() {
    let module = common::bytecode_ok(
        "pub trait Echo<T> { fn get(self) -> T; } pub struct Pair { val number: i32 } impl Echo<i32> for Pair { fn get(self) -> i32 { self.number } } fn main() {}",
    );
    assert_eq!(
        module.modules[module.root.index()].interface_tables.len(),
        1
    );
    assert_eq!(
        module.modules[module.root.index()].interface_tables[0]
            .methods
            .len(),
        1
    );
    verify_program(&module, &Default::default()).unwrap();
    let artifact =
        KbcArtifact::from_program(module, ArtifactBuildOptions::default(), &Default::default())
            .unwrap();
    KbcArtifact::from_bytes(&artifact.to_bytes().unwrap())
        .unwrap()
        .validate_for_loader(&ArtifactCompatibility::default(), &Default::default())
        .unwrap();
}

#[test]
fn applied_trait_method_bounds_match_across_binder_owners() {
    let module = common::bytecode_ok(
        "pub trait Marker<T> {} pub struct Holder {} impl Marker<i32> for Holder {} pub trait Consumer<T> { fn take<U: Marker<T>>(self, value: U) -> U; } impl Consumer<i32> for Holder { fn take<V: Marker<i32>>(self, value: V) -> V { value } } fn main() {}",
    );
    verify_program(&module, &Default::default()).unwrap();
}

#[test]
fn applied_trait_template_keeps_impl_and_trait_arguments() {
    let module = common::bytecode_ok(
        "pub trait Echo<T> { fn get(self) -> T; } pub struct Holder<T> { val value: T } impl<T> Echo<T> for Holder<T> { fn get(self) -> T { self.value } } fn main() {}",
    );
    assert_eq!(
        module.modules[module.root.index()].interface_tables.len(),
        1
    );
    assert!(
        module.modules[module.root.index()].interface_tables[0]
            .methods
            .is_empty()
    );
    assert!(module.modules[module.root.index()].public_items.iter().any(|item| matches!(item,
        PublicItem::InterfaceTable(table)
            if table.generic_params.len() == 1
                && matches!((table.trait_type).kind(), TyKind::Trait(instance) if instance.arguments.len() == 1))));
}

#[test]
fn generic_interface_implementation_specializes_reachable_method() {
    let module = common::bytecode_ok(
        "pub trait Get { fn get(self) -> i32; } pub struct Holder<T> { val value: T } impl<T> Get for Holder<T> { fn get(self) -> i32 { 42 } } fn erase<T: Get>(x: T) -> Get { x } fn read(x: Get) -> i32 { x.get() } fn main() -> (i32, i32) { (read(erase(Holder { value: 1 })), read(Holder { value: \"a\" })) }",
    );
    assert_eq!(
        module.modules[module.root.index()].interface_tables.len(),
        3
    );
    let slots = module.modules[module.root.index()]
        .interface_tables
        .iter()
        .flat_map(|table| &table.methods)
        .collect::<Vec<_>>();
    assert_eq!(slots.len(), 2);
    let abi = module.modules[module.root.index()]
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some(table),
            _ => None,
        })
        .unwrap();
    assert_eq!(abi.generic_params.len(), 1);
    assert!(abi.methods[0].signature.generic_params.is_empty());
    let arguments = slots
        .iter()
        .map(|slot| {
            module.modules[module.root.index()].functions[script_target(slot.target).index()]
                .identity
                .as_ref()
                .unwrap()
                .arguments
                .clone()
        })
        .collect::<Vec<_>>();
    assert!(arguments.contains(&vec![Ty::builtin(kagari_types::scalar::BuiltinType::I32)]));
    assert!(arguments.contains(&vec![Ty::builtin(
        kagari_types::scalar::BuiltinType::String
    )]));
    let mut wrong_arity = module.clone();
    let method = slots[0].target;
    let method = script_target(method).index();
    wrong_arity.modules[wrong_arity.root.index()].functions[method]
        .identity
        .as_mut()
        .unwrap()
        .arguments
        .clear();
    wrong_arity.modules[wrong_arity.root.index()].function_table[method].identity =
        wrong_arity.modules[wrong_arity.root.index()].functions[method]
            .identity
            .clone();
    // Named-signature arity is checked during access-flow validation, before
    // interface-table validation can inspect the malformed method target.
    let error = verify_program(&wrong_arity, &Default::default()).unwrap_err();
    assert!(
        matches!(
            error,
            BytecodeVerificationError::InvalidOperation {
                function,
                reason: "invalid collection access flow",
            } if function == script_target(slots[0].target)
        ),
        "unexpected wrong-arity diagnostic: {error:?}"
    );
}

#[test]
fn generic_interface_slot_requires_instantiated_method_layout() {
    let module = common::bytecode_ok(
        "pub trait Echo<T> { fn get(self) -> T; } pub struct Holder<T> { val value: T } impl<T> Echo<T> for Holder<T> { fn get(self) -> T { self.value } } fn read(x: Echo<i32>) -> i32 { x.get() } fn main() -> i32 { read(Holder { value: 7 }) }",
    );
    assert_eq!(
        module.modules[module.root.index()]
            .interface_tables
            .iter()
            .map(|table| table.methods.len())
            .sum::<usize>(),
        1
    );
    verify_program(&module, &Default::default()).unwrap();
    let mut wrong_instance = module;
    let method = wrong_instance.modules[wrong_instance.root.index()]
        .interface_tables
        .iter()
        .flat_map(|table| &table.methods)
        .next()
        .unwrap()
        .target;
    let method = script_target(method).index();
    wrong_instance.modules[wrong_instance.root.index()].functions[method]
        .identity
        .as_mut()
        .unwrap()
        .arguments[0] = Ty::builtin(kagari_types::scalar::BuiltinType::Bool);
    wrong_instance.modules[wrong_instance.root.index()].function_table[method].identity =
        wrong_instance.modules[wrong_instance.root.index()].functions[method]
            .identity
            .clone();
    assert!(matches!(
        verify_program(&wrong_instance, &Default::default()),
        Err(BytecodeVerificationError::InvalidOperation {
            reason: "invalid collection access flow",
            ..
        })
    ));
}

#[test]
fn concrete_interface_methods_have_verified_executable_slots() {
    let module = common::bytecode_ok(
        "pub struct Pair { val number: i32 } pub trait Number { fn get(self) -> i32; } impl Number for Pair { fn get(self) -> i32 { self.number } } fn main() -> i32 { 1 }",
    );
    assert_eq!(
        module.modules[module.root.index()].interface_tables.len(),
        1
    );
    let table = &module.modules[module.root.index()].interface_tables[0];
    assert_eq!(table.methods.len(), 1);
    let slot = &table.methods[0];
    assert_eq!(slot.method.name().unwrap(), "get");
    let function =
        &module.modules[module.root.index()].functions[script_target(slot.target).index()];
    let identity = function.identity.as_ref().unwrap();
    assert_eq!(identity.declaration.name().unwrap(), "get");
    assert_eq!(
        identity.declaration.segments().first().unwrap().kind,
        kagari_base::identity::DefinitionKind::Impl
    );
    assert!(identity.arguments.is_empty());
    verify_program(&module, &Default::default()).unwrap();

    let artifact = KbcArtifact::from_program(
        module.clone(),
        ArtifactBuildOptions::default(),
        &Default::default(),
    )
    .unwrap();
    let decoded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    decoded
        .validate_for_loader(&ArtifactCompatibility::default(), &Default::default())
        .unwrap();
    assert_eq!(
        decoded.program.modules[decoded.program.root.index()].interface_tables[0].methods[0].target,
        slot.target
    );

    let mut missing = module.clone();
    missing.modules[missing.root.index()].interface_tables[0]
        .methods
        .clear();
    assert!(matches!(
        verify_program(&missing, &Default::default()),
        Err(BytecodeVerificationError::InvalidInterfaceTable)
    ));
    let mut wrong_target = module.clone();
    wrong_target.modules[wrong_target.root.index()].interface_tables[0].methods[0].target =
        CallableTarget::Script(
            wrong_target.modules[wrong_target.root.index()]
                .functions
                .iter()
                .find(|function| function.name == "main")
                .unwrap()
                .id,
        );
    assert!(matches!(
        verify_program(&wrong_target, &Default::default()),
        Err(BytecodeVerificationError::InvalidInterfaceTable)
    ));
    let mut wrong_method = module.clone();
    common::edit_definition(
        &mut wrong_method.modules[wrong_method.root.index()].interface_tables[0].methods[0].method,
        |_, segments| segments.last_mut().unwrap().name = "other",
    );
    assert!(matches!(
        verify_program(&wrong_method, &Default::default()),
        Err(BytecodeVerificationError::InvalidInterfaceTable)
    ));
    let mut missing_table = module;
    missing_table.modules[missing_table.root.index()]
        .interface_tables
        .clear();
    assert!(matches!(
        verify_program(&missing_table, &Default::default()),
        Err(BytecodeVerificationError::InvalidInterfaceTable)
    ));
}

#[test]
fn source_interface_coercion_links_an_imported_implementation_table() {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    for (name, source) in [
        (
            "dependency",
            "pub trait Tag { fn tag(self) -> i32; } impl Tag for i32 { fn tag(self) -> i32 { self + 1 } }",
        ),
        (
            "root",
            "use pkg::dependency::Tag; fn accept(value: Tag) -> i32 { value.tag() } fn main() -> i32 { accept(7) }",
        ),
    ] {
        let uri = format!("mem://{name}");
        sources
            .bind_module(&uri, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let revision = sources.set(&uri, source.into(), SourceLayer::Base).unwrap();
        if name == "root" {
            root = Some(revision);
        }
    }
    let snapshot = SemanticDb::default()
        .snapshot(capture(sources.snapshot()), &Default::default())
        .unwrap();
    let checked = snapshot
        .check_program(root.unwrap(), &Default::default())
        .unwrap();
    let ir = lower_program_with_demands(&compilation(&checked), &Default::default(), None).unwrap();
    let mut forged = ir.clone().into_unverified();
    let root_ir = forged
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap();
    let implementation = root_ir
        .functions
        .iter_mut()
        .flat_map(|function| &mut function.blocks)
        .flat_map(|block| &mut block.instructions)
        .find_map(|instruction| match instruction {
            Instruction::MakeInterface {
                target: MirConstruction::Declared { implementation, .. },
                ..
            } => Some(implementation),
            _ => None,
        })
        .unwrap();
    let kagari_exec::exec_types::bridges::InterfaceTableKey::Authored(declaration) = implementation
    else {
        unreachable!()
    };
    common::edit_definition(declaration, |_, segments| {
        segments.last_mut().unwrap().name = "forged"
    });
    let error = mir_program::verify_program(forged, &Default::default()).unwrap_err();
    assert!(
        matches!(
            error.kind,
            mir_program::ProgramErrorKind::Verification(MirVerificationError {
                kind: MirVerificationErrorKind::InvalidInstance,
                ..
            })
        ),
        "{error:?}"
    );
    assert!(error.module.path_eq(&["root"]));
    let mut forged_call = ir.clone().into_unverified();
    let method_slot = forged_call
        .modules
        .iter_mut()
        .find(|module| module.identity.path_eq(&["root"]))
        .unwrap()
        .functions
        .iter_mut()
        .flat_map(|function| &mut function.blocks)
        .flat_map(|block| &mut block.instructions)
        .find_map(|instruction| match instruction {
            Instruction::Call {
                callee: CallTarget::InterfaceMethod(contract),
                ..
            } => Some(&mut contract.method_slot),
            _ => None,
        })
        .unwrap();
    *method_slot = 99;
    assert!(matches!(
        mir_program::verify_program(forged_call, &Default::default()),
        Err(mir_program::ProgramError {
            kind: mir_program::ProgramErrorKind::InterfaceContract(_),
            ..
        })
    ));
    let bytecode = crate::bytecode::lower_program_to_bytecode(&ir, &Default::default())
        .map(|program| program.into_unverified())
        .unwrap();
    let root_module = &bytecode.modules[bytecode.root.index()];
    assert!(root_module.functions.iter().flat_map(|function| &function.instructions).any(
        |instruction| matches!(instruction, BytecodeInstruction::MakeInterface { target: BytecodeConstruction::Declared { module, .. }, .. } if module.index() != bytecode.root.index())
    ));
    assert!(root_module.functions.iter().flat_map(|function| &function.instructions).any(
        |instruction| matches!(instruction, BytecodeInstruction::Call { callee: KagaribytecodeCallTarget::InterfaceMethod { module, .. }, .. } if module.index() != bytecode.root.index())
    ));
    verify_program(&bytecode, &Default::default()).unwrap();
    let mut invalid = bytecode.clone();
    let call = invalid.modules[bytecode.root.index()]
        .functions
        .iter_mut()
        .flat_map(|function| &mut function.instructions)
        .find_map(|instruction| match instruction {
            BytecodeInstruction::Call {
                callee: KagaribytecodeCallTarget::InterfaceMethod { contract, .. },
                ..
            } => Some(&mut contract.method_slot),
            _ => None,
        })
        .unwrap();
    *call = 99;
    assert!(verify_program(&invalid, &Default::default()).is_err());
    let mut wrong_owner = bytecode.clone();
    let owner_slot = wrong_owner.modules[bytecode.root.index()]
        .functions
        .iter_mut()
        .flat_map(|function| &mut function.instructions)
        .find_map(|instruction| match instruction {
            BytecodeInstruction::Call {
                callee: KagaribytecodeCallTarget::InterfaceMethod { module, .. },
                ..
            } => Some(module),
            _ => None,
        })
        .unwrap();
    *owner_slot = bytecode.root;
    assert!(verify_program(&wrong_owner, &Default::default()).is_err());
}

#[test]
fn forged_interface_method_slots_are_rejected_before_execution() {
    let original = common::bytecode_ok(
        "trait Tag { fn tag(self) -> i32; } impl Tag for i32 { fn tag(self) -> i32 { self } } fn read(value: Tag) -> i32 { value.tag() } fn main() -> i32 { read(7) }",
    );
    verify_program(&original, &Default::default()).unwrap();
    for corruption in ["slot", "owner", "argument"] {
        let mut forged = original.clone();
        let function = forged.modules[forged.root.index()]
            .functions
            .iter_mut()
            .find(|function| function.name == "read")
            .unwrap();
        let instruction = function
            .instructions
            .iter_mut()
            .find(|instruction| {
                matches!(
                    instruction,
                    BytecodeInstruction::Call {
                        callee: KagaribytecodeCallTarget::InterfaceMethod { .. },
                        ..
                    }
                )
            })
            .unwrap();
        let BytecodeInstruction::Call { callee, args, .. } = instruction else {
            unreachable!()
        };
        let KagaribytecodeCallTarget::InterfaceMethod { contract, .. } = callee else {
            unreachable!()
        };
        match corruption {
            "slot" => contract.method_slot = 99,
            "owner" => {
                common::edit_definition(&mut contract.interface.declaration, |_, segments| {
                    segments.last_mut().unwrap().name = "Other"
                })
            }
            "argument" => args[0] = Slot::new(999),
            _ => unreachable!(),
        }
        assert!(
            verify_program(&forged, &Default::default()).is_err(),
            "accepted {corruption}"
        );
    }
}

#[test]
fn private_interface_tables_must_match_their_trait_contract() {
    let original = common::bytecode_ok(
        "trait Readable { fn get(self) -> i32; } struct Counter { val value: i32 } impl Readable for Counter { fn get(self) -> i32 { self.value } } fn main() {}",
    );
    let index = original.modules[original.root.index()]
        .public_items
        .iter()
        .position(|item| matches!(item, PublicItem::InterfaceTable(_)))
        .unwrap();
    assert_eq!(
        original.modules[original.root.index()]
            .trait_contracts
            .len(),
        1
    );
    verify_program(&original, &Default::default()).unwrap();
    for corruption in ["result", "roster", "missing trait"] {
        let mut forged = original.clone();
        match corruption {
            "result" => {
                let PublicItem::InterfaceTable(table) =
                    &mut forged.modules[forged.root.index()].public_items[index]
                else {
                    unreachable!()
                };
                table.methods[0].signature.return_type = Ty::builtin(BuiltinType::Bool);
            }
            "roster" => {
                let PublicItem::InterfaceTable(table) =
                    &mut forged.modules[forged.root.index()].public_items[index]
                else {
                    unreachable!()
                };
                table.methods.clear();
            }
            "missing trait" => forged.modules[forged.root.index()].trait_contracts.clear(),
            _ => unreachable!(),
        }
        assert!(
            matches!(
                verify_program(&forged, &Default::default()),
                Err(BytecodeVerificationError::InvalidPublicAbi)
            ),
            "{corruption}"
        );
    }
}
