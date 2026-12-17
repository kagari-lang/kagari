pub(crate) mod projection;
mod re02;

use super::{LinkError, StagedProgram};
use crate::vm::{Argument, Fault, RuntimeLimits, Value, Vm, publication::SharedProgram};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    evidence::project_evidence,
    program::ConstantOperand,
    program::ModuleRef,
    program::{
        CompactFunction, CompactModule, CompactProgram, CompactTarget, Origin, PcOrigin,
        TypedConstant,
    },
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::{FnDecl, callable::CallableImplementation},
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    exports::ExportNamespace,
    ids::FunctionRef,
    updates::{BodyClassification, BodyRecord, BodyRequirement, SourceRecord, UpdateEvidence},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::{ptr, sync::Arc};

pub(crate) fn empty_product(name: &str) -> CompactProgram {
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![CompactModule {
            identity: ModuleIdentity::single_file(name),
            dependencies: Vec::new(),
            contract: Default::default(),
            external_types: Vec::new(),
            structures: Vec::new(),
            enumerations: Vec::new(),
            constants: Vec::new(),
            statics: Vec::new(),
            vtables: Vec::new(),
            native_imports: Vec::new(),
            host_fields: Vec::new(),
        }],
        functions: Vec::new(),
        exports: Default::default(),
        source_manifest: None,
        update_evidence: UpdateEvidence {
            source_manifest: None,
            sources: Vec::new(),
            bodies: Vec::new(),
            initializers: Vec::new(),
            targets: Vec::new(),
            selections: Vec::new(),
        },
    }
}

pub(crate) fn add_body(program: &mut CompactProgram, name: &str, result: Ty) -> usize {
    let module = &mut program.modules[0];
    let declaration = DefinitionId::root(module.identity.clone())
        .unwrap()
        .child(DefinitionKind::Function, name, 0)
        .unwrap();
    let identity = ConcreteFunctionIdentity {
        declaration: declaration.clone(),
        arguments: Vec::new(),
        generated: None,
    };
    let signature = Signature {
        params: Vec::new(),
        result: result.clone(),
    };
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(FnDecl {
            host_policy: None,
            method_policy: Default::default(),
            implementation: CallableImplementation::Script,
            signature: FnSignatureCore {
                name: name.into(),
                params: Vec::new(),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                return_type: result,
            },
        }),
    });
    let index = program.functions.len();
    program.functions.push(CompactFunction {
        identity: identity.clone(),
        signature: signature.clone(),
        refs: Vec::new(),
        scalars: Vec::new(),
        max_out_refs: 0,
        max_out_scalars: 0,
        is_async: false,
        words: Vec::new(),
        switches: Vec::new(),
        interface_calls: Vec::new(),
        debug: Default::default(),
    });
    program.update_evidence.bodies.push(BodyRecord {
        requirement: BodyRequirement {
            origin: identity.clone(),
            calls: Vec::new(),
        },
        classification: BodyClassification::Named(declaration.clone()),
        signature,
        captures: Vec::new(),
        initializer_code: None,
        actual_format: 0,
        actual_instructions: Vec::new(),
    });
    program.update_evidence.sources.push(SourceRecord {
        declaration,
        tokens: Vec::new(),
        inputs: Vec::new(),
        calls: Vec::new(),
        bodies: vec![identity],
    });
    index
}

pub(crate) fn emit(body: &mut CompactFunction, opcode: Opcode, operands: Operands) {
    body.debug.origins.push(PcOrigin {
        pc: body.words.len() as u32,
        origin: Origin::Synthetic,
    });
    body.words
        .extend_from_slice(encode(opcode, operands).unwrap().as_words());
}

// Only heap tests use this opaque lease. The mock bodies are never executed.
#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
pub(crate) fn describe_closure(
    lease: &mut Arc<super::CodeLease>,
    body: super::BodyIndex,
    tag: u16,
    counts: [usize; 2],
) {
    let target = &mut Arc::get_mut(lease).unwrap().bodies[body.0 as usize];
    target.closure_tag = tag;
    target.closure_captures = Some(counts);
}

pub(crate) fn calling_product(helper: TypedConstant, renumber: bool) -> CompactProgram {
    let mut program = empty_product("link-test");
    let unit = Ty::builtin(BuiltinType::Unit);
    let scalar = Ty::builtin(helper.ty);
    let (entry, callee) = if renumber {
        let callee = add_body(&mut program, "helper", scalar.clone());
        let extra = add_body(&mut program, "extra", unit.clone());
        emit(
            &mut program.functions[extra],
            Opcode::ReturnUnit,
            Operands::None,
        );
        (add_body(&mut program, "main", unit), callee)
    } else {
        (
            add_body(&mut program, "main", unit),
            add_body(&mut program, "helper", scalar.clone()),
        )
    };
    program.exports.entry = Some(program.functions[entry].identity.declaration.clone());
    let caller = &mut program.functions[entry];
    caller.scalars.push(SlotType::Value(scalar.clone()));
    emit(
        caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
            target: callee as u32,
        },
    );
    emit(caller, Opcode::ReturnUnit, Operands::None);
    let callee = &mut program.functions[callee];
    callee.scalars.push(SlotType::Value(scalar));
    program.modules[0].constants = vec![helper];
    emit(callee, Opcode::JumpLong, Operands::Jump { offset: 2 });
    emit(
        callee,
        Opcode::LoadConstWide,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(callee, Opcode::ReturnScalar, Operands::A { a: 0 });
    program
}

pub(crate) fn i32_constant(value: i32) -> TypedConstant {
    TypedConstant {
        ty: BuiltinType::I32,
        value: ConstantOperand::I32(value),
    }
}

pub(crate) fn wire_draft(mut program: CompactProgram) -> CompactProgram {
    let cancel = CancellationToken::default();
    project_evidence(&mut program, &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    wire::decode(&bytes, &cancel).unwrap()
}

pub(crate) fn verify(program: CompactProgram) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(wire_draft(program), &CancellationToken::default()).unwrap()
}

#[test]
fn renumbering_preserves_call_slots_without_sharing_bodies_or_pinning_the_base() {
    let cancel = CancellationToken::default();
    let initial = calling_product(i32_constant(-7), false);
    let helper = initial.functions[1].identity.clone();
    let first = StagedProgram::link(verify(initial), &cancel).unwrap();
    let next = calling_product(i32_constant(-19), true);
    let extra = next.functions[1].identity.clone();
    let second = first
        .prepare_successor(&cancel, |_| Ok(wire_draft(next)))
        .unwrap();

    let entry = first.image.entry().unwrap();
    assert_eq!(second.image.entry(), Some(entry));
    let slot = first.function_ref(&helper).unwrap();
    assert_eq!(second.function_ref(&helper), Some(slot));
    assert_eq!(second.function_ref(&extra), Some(FunctionRef::new(2)));
    for image in [&first.image, &second.image] {
        let caller = image.function(entry).unwrap();
        let call = caller.instruction(0);
        assert_eq!(call.opcode(), Opcode::CallDirect);
        assert_eq!(call.extension().function_target() as usize, slot.index());
        assert_eq!(call.direct_result(), Some(ResultSlot::Scalar(0)));
        assert_eq!(call.next_pc(0), 2);
        assert!(caller.park(caller.entry_pc).is_none());
        assert_eq!(caller.packed_instructions().count(), 2);
        assert_eq!(caller.word_pc(caller.entry_pc.next()), 2);
    }
    let old_body = first.image.function(slot).unwrap();
    let new_body = second.image.function(slot).unwrap();
    assert!(!ptr::eq(old_body, new_body));
    assert_eq!(old_body.constant_bits(0), Some(-7_i64 as u64));
    assert_eq!(new_body.constant_bits(0), Some(-19_i64 as u64));
    assert_eq!(new_body.packed_instructions().count(), 3);
    let jump = new_body.instruction(0);
    assert_eq!(
        (jump.opcode(), jump.next_pc(0), jump.branch_target()),
        (Opcode::JumpLong, 2, 1)
    );
    let load = new_body.instruction(2);
    assert_eq!((load.opcode(), load.next_pc(2)), (Opcode::LoadConstWide, 4));
    assert_eq!(new_body.instruction(4).opcode(), Opcode::ReturnScalar);
    // Original word spans remain observable without replicating records.
    let mut pc = new_body.entry_pc;
    for (start, next) in [(0, 2), (2, 4), (4, 5)] {
        assert_eq!(new_body.word_pc(pc), start);
        assert_eq!(new_body.exec_pc(start), pc);
        let record = *new_body.record(pc);
        pc = pc.next();
        assert_eq!(record.next_pc(start), next);
        for word in start..next {
            assert_eq!(new_body.instruction(word), record);
        }
    }
    assert_eq!(new_body.symbols.origin(4), Some(&Origin::Synthetic));

    let retired = Arc::downgrade(&first.image.code);
    drop(first);
    assert!(retired.upgrade().is_none());
    assert_eq!(
        second.image.function(slot).unwrap().constant_bits(0),
        Some(-19_i64 as u64)
    );
}

#[test]
fn staging_requires_a_matching_root_and_exact_base_for_publication() {
    let cancel = CancellationToken::default();
    let first = StagedProgram::link(verify(empty_product("first")), &cancel).unwrap();
    let shared = SharedProgram::new(first.clone());
    let mut winner = None;
    let stale = shared
        .prepare(&cancel, |selected| {
            assert_eq!(selected.image_id(), first.image.image_id());
            let next = shared
                .prepare(&cancel, |_| Ok(wire_draft(empty_product("first"))))
                .unwrap();
            shared.publish(next.clone()).unwrap();
            winner = Some(next);
            // The draft completes after publication changes, but it was built
            // against `selected`, not its replacement.
            Ok(wire_draft(empty_product("first")))
        })
        .unwrap();
    let winner = winner.unwrap();
    assert_eq!(stale.image.epoch(), winner.image.epoch());
    assert_eq!(stale.base_image_id(), Some(first.image.image_id()));
    assert!(matches!(shared.publish(stale), Err(Fault::StaleImage)));
    let separate = StagedProgram::link(verify(empty_product("first")), &cancel).unwrap();
    assert!(matches!(shared.publish(separate), Err(Fault::StaleImage)));
    assert_eq!(
        shared
            .prepare(&cancel, |_| Ok(empty_product("other")))
            .unwrap_err(),
        LinkError::DifferentRoot
    );
    assert!(matches!(
        shared.prepare(&cancel, |_| {
            let mut draft = empty_product("first");
            draft.modules.clear();
            Ok(draft)
        }),
        Err(LinkError::CandidateVerification(_))
    ));
    assert!(Arc::ptr_eq(&shared.snapshot(), &winner.image));
    let third = shared
        .prepare(&cancel, |_| Ok(wire_draft(empty_product("first"))))
        .unwrap();
    assert_eq!(third.base_image_id(), Some(winner.image.image_id()));
    shared.publish(third).unwrap();
}

#[test]
fn reload_diagnoses_original_declarations_before_linking_their_slots() {
    let cancel = CancellationToken::default();
    let initial = calling_product(i32_constant(-7), false);
    let helper = initial.functions[1].identity.clone();
    let first = StagedProgram::link(verify(initial), &cancel).unwrap();
    let changed = calling_product(
        TypedConstant {
            ty: BuiltinType::I64,
            value: ConstantOperand::I64(-7),
        },
        true,
    );
    assert_eq!(
        first
            .prepare_successor(&cancel, |_| Ok(wire_draft(changed)))
            .unwrap_err(),
        LinkError::IncompatibleDeclaration(helper.declaration),
    );
    let entry = first.image.function(first.image.entry().unwrap()).unwrap();
    assert_eq!(
        first
            .prepare_successor(&cancel, |_| Ok(wire_draft(empty_product("link-test"))))
            .unwrap_err(),
        LinkError::IncompatibleDeclaration(entry.symbols.version.function.declaration.clone()),
    );
}

const INTERFACES: &str = include_str!("../../tests/fixtures/compact-kernel-interfaces.kgr");

pub(crate) fn authored(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    let file = Arc::new(SourceFile::new(uri, source));
    let root = file.id();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &MirLoweringOptions::default(), None).unwrap();
    wire_draft(compact_emit::emit(&mir, cancel).unwrap())
}

#[test]
fn named_value_keeps_boxed_arguments_and_results_after_its_constructor_disappears() {
    const SOURCE: &str = include_str!("../../tests/fixtures/compact-named-pairs.kgr");
    let cancel = CancellationToken::default();
    let compile = |source: &str| authored("compact-named-pairs.kgr", source, &cancel);
    let program = compile(SOURCE);
    let shift = program
        .functions
        .iter()
        .find(|f| f.identity.declaration.name() == Some("shift"))
        .unwrap()
        .identity
        .clone();
    let initial = projection::link_projected(
        VerifiedCompactProgram::new(program, &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let slot = initial.function_ref(&shift).unwrap();
    let make = initial.bind_export("make").unwrap();
    let invoke = initial.bind_export("invoke").unwrap();
    let shared = Arc::new(SharedProgram::new(initial));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let Value::Ref(old) = actor.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected a named function value");
    };
    let input = 1_u64 << 60;
    let args = [Argument::Ref(&old), Argument::Scalar(input)];
    assert!(matches!(actor.run_named(&invoke, &args, &cancel).unwrap(),
        Value::Scalar(value) if value == input + 1));

    let redirected = SOURCE.replace(
        "val callable = shift;",
        "fn alternate(value: Wide) -> Wide { value }\n    val callable = alternate;",
    );
    // Skip one publication. Both successors can see the direct call to
    // shift, but neither takes its address. The old value still can call it.
    for delta in [2, 3] {
        let program = compile(&redirected.replace("n + 1", &format!("n + {delta}")));
        if delta == 3 {
            let fresh = projection::link_projected(
                VerifiedCompactProgram::new(program.clone(), &cancel).unwrap(),
                &cancel,
            )
            .unwrap();
            let body = fresh
                .image
                .function(fresh.function_ref(&shift).unwrap())
                .unwrap();
            assert_eq!(body.transport().0.len(), 1);
            assert_eq!(body.native_result(), Some(body.transport().0[0]));
        }
        let next = shared.prepare(&cancel, |_| Ok(program)).unwrap();
        assert_eq!(next.function_ref(&shift), Some(slot));
        let body = next.image.function(slot).unwrap();
        assert!(body.transport().0.is_empty());
        assert!(body.native_result().is_none());
        shared.publish(next).unwrap();
    }
    assert!(matches!(actor.run_named(&invoke, &args, &cancel).unwrap(),
        Value::Scalar(value) if value == input + 3));
}

fn method(program: &CompactProgram, interface: &str) -> ConcreteFunctionIdentity {
    let module = &program.modules[program.root.index()];
    let key = module.contract.public_items.iter().find_map(|item| match item {
        PublicItem::InterfaceTable(table) if matches!(table.trait_type.kind(), TyKind::Trait(ty) if ty.declaration.name() == Some(interface)) => Some(&table.key),
        _ => None,
    }).unwrap();
    let table = module
        .vtables
        .iter()
        .find(|table| &table.application.key == key)
        .unwrap();
    table
        .targets
        .iter()
        .find_map(|target| {
            let CompactTarget::Function(slot) = target else {
                return None;
            };
            let identity = &program.functions[slot.index()].identity;
            (identity.declaration.name() == Some("read")).then(|| identity.clone())
        })
        .expect("expected the checked script read method")
}

#[test]
fn semantic_impl_reordering_does_not_retarget_existing_named_bindings_or_boxes() {
    let cancel = CancellationToken::default();
    let uri = "compact-impl-reorder.kgr";
    // The cold static's canonical recipe calls an impl-owned method. Moving
    // the impls changes its raw target but not the recipe's meaning.
    let source = format!(
        "{INTERFACES}\nstatic val TOTAL: i32 = counter(3).snapshot(counter(7)).value;\npub fn total() -> i32 {{ TOTAL }}\n"
    );
    let old = authored(uri, &source, &cancel);
    let read = method(&old, "Read");
    let other = method(&old, "Other");
    assert_ne!(read, other);
    let find = |name| {
        old.functions
            .iter()
            .find(|body| body.identity.declaration.name() == Some(name))
            .unwrap()
            .identity
            .clone()
    };
    let [make, counter, invoke, total] = ["make", "counter", "invoke", "total"].map(find);
    let initial =
        StagedProgram::link(VerifiedCompactProgram::new(old, &cancel).unwrap(), &cancel).unwrap();
    let [make, counter, invoke, total, bound_read, bound_other] =
        [make, counter, invoke, total, read.clone(), other.clone()]
            .map(|id| initial.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(initial.clone()));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let mut value = |entry, n| {
        let Value::Ref(root) = actor
            .run_named(entry, &[Argument::Scalar(n)], &cancel)
            .unwrap()
        else {
            panic!("expected ref")
        };
        root
    };
    let old_box = value(&make, 3);
    let this = value(&counter, 3);
    let arg = value(&counter, 7);
    let (prefix, first) = source.split_once("impl Read for Counter").unwrap();
    let (first, second) = first.split_once("impl Other for Counter").unwrap();
    let (second, suffix) = second.split_once("pub fn counter").unwrap();
    let reordered = format!(
        "{prefix}impl Other for Counter{second}impl Read for Counter{}pub fn counter{suffix}",
        first.replace("* 10", "* 100").replace("* 2", "* 3")
    );
    let candidate = shared
        .prepare(&cancel, |_| {
            let next = authored(uri, &reordered, &cancel);
            // The two raw IDs are recycled for the opposite semantic owners.
            assert_eq!(method(&next, "Read"), other);
            assert_eq!(method(&next, "Other"), read);
            Ok(next)
        })
        .unwrap();
    assert_eq!(
        candidate.image.resolve_named(&bound_read),
        initial.image.resolve_named(&bound_read)
    );
    assert_eq!(
        candidate.image.resolve_named(&bound_other),
        initial.image.resolve_named(&bound_other)
    );
    assert_eq!(candidate.function_ref(&other), initial.function_ref(&read));
    assert_eq!(candidate.function_ref(&read), initial.function_ref(&other));
    shared.publish(candidate).unwrap();
    assert!(matches!(
        actor.run_named(&total, &[], &cancel),
        Ok(Value::Scalar(16))
    ));
    for (entry, receiver, expected) in [
        (&invoke, &old_box, 325),
        (&bound_read, &this, 309),
        (&bound_other, &this, 12),
    ] {
        let args = [
            Argument::Ref(receiver),
            Argument::Scalar(2),
            Argument::Ref(&arg),
        ];
        assert!(
            matches!(actor.run_named(entry, &args, &cancel).unwrap(), Value::Scalar(bits) if bits == expected)
        );
    }
}

#[test]
fn diagnostics_preserve_an_authored_member_in_coalesced_inherent_headers() {
    const FIRST: &str = "impl Counter {\n    fn first(self) -> i32 { self.value }\n}\n";
    const SECOND: &str = "impl Counter {\n    fn second(self) -> i32 { self.value }\n}\n";
    let cancel = CancellationToken::default();
    let uri = "compact-reload-coalesced-headers.kgr";
    let source = format!("{INTERFACES}\n{FIRST}\n{SECOND}");
    let old = authored(uri, &source, &cancel);
    let definitions = &old.modules[old.root.index()].contract.named_declarations;
    let member = |name| {
        definitions
            .iter()
            .find(|record| record.declaration.name() == Some(name))
            .unwrap()
            .declaration
            .clone()
    };
    let first = member("first");
    let second = member("second");
    assert_ne!(first.parent(), second.parent());
    let initial = StagedProgram::link(verify(old), &cancel).unwrap();
    let changed = format!("{INTERFACES}\n{FIRST}");
    assert_eq!(
        initial
            .prepare_successor(&cancel, |_| Ok(authored(uri, &changed, &cancel)))
            .unwrap_err(),
        LinkError::IncompatibleDeclaration(second)
    );
}

#[test]
fn a_binding_from_a_losing_candidate_cannot_enter_the_winners_new_slot() {
    let cancel = CancellationToken::default();
    let initial = StagedProgram::link(verify(empty_product("sibling-bindings")), &cancel).unwrap();
    let shared = Arc::new(SharedProgram::new(initial));
    let prepare = |name| {
        let mut identity = None;
        let candidate = shared
            .prepare(&cancel, |_| {
                let mut program = empty_product("sibling-bindings");
                let slot = add_body(&mut program, name, Ty::builtin(BuiltinType::Unit));
                emit(
                    &mut program.functions[slot],
                    Opcode::ReturnUnit,
                    Operands::None,
                );
                identity = Some(program.functions[slot].identity.clone());
                Ok(wire_draft(program))
            })
            .unwrap();
        let identity = identity.unwrap();
        let slot = candidate.function_ref(&identity).unwrap();
        let binding = candidate.bind_named(&identity).unwrap();
        (candidate, slot, binding)
    };
    let (loser, left_slot, left) = prepare("left");
    let (winner, right_slot, right) = prepare("right");
    assert_eq!(left_slot, right_slot);
    let mut dedicated = Vm::dedicated(winner.image.clone(), RuntimeLimits::default());
    assert!(
        matches!(dedicated.run_named(&left, &[], &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
    shared.publish(winner).unwrap();
    assert!(matches!(shared.publish(loser), Err(Fault::StaleImage)));
    let mut vm = Vm::actor(shared, RuntimeLimits::default());
    assert!(
        matches!(vm.run_named(&left, &[], &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
    assert!(matches!(
        vm.run_named(&right, &[], &cancel).unwrap(),
        Value::Unit
    ));
}

#[test]
fn reload_preserves_uninstantiated_private_declarations() {
    let cancel = CancellationToken::default();
    let uri = "compact-unused-contract.kgr";
    let baseline = format!("{INTERFACES}\nfn dormant<T>(value: T) -> T {{ value }}\n");
    let product = authored(uri, &baseline, &cancel);
    assert!(
        !product
            .functions
            .iter()
            .any(|body| body.identity.declaration.name() == Some("dormant"))
    );
    let initial = StagedProgram::link(
        VerifiedCompactProgram::new(product, &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let changed = baseline
        .replace("value: T", "value: i32")
        .replace("-> T { value }", "-> i32 { value }");
    assert!(
        matches!(initial.prepare_successor(&cancel, |_| Ok(authored(uri, &changed, &cancel))),
        Err(LinkError::IncompatibleDeclaration(id)) if id.name() == Some("dormant"))
    );
}

#[test]
fn a_compatible_alias_does_not_excuse_losing_a_canonical_namespace() {
    let cancel = CancellationToken::default();
    let mut old = empty_product("compact-public-paths");
    old.modules.extend(empty_product("old-namespace").modules);
    old.modules.extend(empty_product("new-namespace").modules);
    old.modules[0]
        .dependencies
        .extend([ModuleRef::new(1), ModuleRef::new(2)]);
    let root = old.modules[0].identity.clone();
    let original = old.modules[1].identity.clone();
    let replacement = old.modules[2].identity.clone();
    let mut namespace = ExportNamespace::default();
    namespace.modules.insert("api".into(), original.clone());
    old.exports.namespaces.insert(root.clone(), namespace);
    old.exports
        .namespaces
        .insert(original.clone(), ExportNamespace::default());
    let initial = StagedProgram::link(verify(old.clone()), &cancel).unwrap();
    assert_eq!(
        initial
            .prepare_successor(&cancel, |_| {
                old.exports.namespaces.remove(&original);
                old.exports
                    .namespaces
                    .insert(replacement.clone(), ExportNamespace::default());
                old.exports
                    .namespaces
                    .get_mut(&root)
                    .unwrap()
                    .modules
                    .insert("api".into(), replacement);
                Ok(wire_draft(old))
            })
            .unwrap_err(),
        LinkError::IncompatibleExports
    );
}

#[test]
fn same_contract_export_retarget_preserves_existing_named_binding() {
    let cancel = CancellationToken::default();
    let mut draft = empty_product("compact-public-function-alias");
    let root = draft.modules[0].identity.clone();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    for (name, value) in [("original", 11), ("replacement", 22)] {
        let slot = add_body(&mut draft, name, i32_ty.clone());
        let contract = &mut draft.modules[0].contract;
        let record = &mut contract.named_declarations[slot];
        record.visibility = Visibility::Public;
        let NamedContract::Function(decl) = &record.contract else {
            unreachable!()
        };
        contract
            .public_items
            .push(PublicItem::Function(decl.clone()));
        let body = &mut draft.functions[slot];
        body.scalars.push(SlotType::Value(i32_ty.clone()));
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
        emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    }
    let [old, new] = [0, 1].map(|slot| draft.functions[slot].identity.clone());
    let mut namespace = ExportNamespace::default();
    namespace
        .functions
        .insert("alias".into(), old.declaration.clone());
    draft.exports.namespaces.insert(root.clone(), namespace);
    let initial = StagedProgram::link(verify(draft.clone()), &cancel).unwrap();
    let retained = initial.bind_named(&old).unwrap();
    let shared = Arc::new(SharedProgram::new(initial));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let next = shared
        .prepare(&cancel, |_| {
            draft
                .exports
                .namespaces
                .get_mut(&root)
                .unwrap()
                .functions
                .insert("alias".into(), new.declaration.clone());
            assert_eq!(
                draft.exports.function(&root, "alias"),
                Some(new.declaration.clone())
            );
            Ok(wire_draft(draft))
        })
        .unwrap();
    let fresh = next.bind_named(&new).unwrap();
    shared.publish(next).unwrap();
    assert!(matches!(
        actor.run_named(&retained, &[], &cancel).unwrap(),
        Value::Scalar(11)
    ));
    assert!(matches!(
        actor.run_named(&fresh, &[], &cancel).unwrap(),
        Value::Scalar(22)
    ));
}

#[test]
fn module_loss_and_ambiguous_locals_report_the_original_inventory() {
    let cancel = CancellationToken::default();
    let mut graph = empty_product("compact-reload-graph");
    graph
        .modules
        .extend(empty_product("compact-reload-dependency").modules);
    graph.modules[0].dependencies.push(ModuleRef::new(1));
    let lost = graph.modules[1].identity.clone();
    let linked = StagedProgram::link(verify(graph), &cancel).unwrap();
    assert_eq!(
        linked
            .prepare_successor(&cancel, |_| Ok(empty_product("compact-reload-graph")))
            .unwrap_err(),
        LinkError::MissingModule(lost)
    );

    let uri = "compact-kernel-ambiguous-reload.kgr";
    let source = include_str!("../../tests/fixtures/compact-kernel-ambiguous-reload.kgr");
    let draft = authored(uri, source, &cancel);
    let local = draft.modules[draft.root.index()]
        .contract
        .named_declarations
        .iter()
        .find(|record| record.ambiguous_local_body.is_some())
        .unwrap()
        .declaration
        .clone();
    let linked = StagedProgram::link(verify(draft.clone()), &cancel).unwrap();
    assert_eq!(
        linked
            .prepare_successor(&cancel, |_| Ok(draft))
            .unwrap_err(),
        LinkError::AmbiguousLocal(local)
    );
}
