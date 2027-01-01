mod debug_homes;
pub(crate) mod patch;
pub(crate) mod projection;
mod range;
mod re02;

use super::{BodyIndex, ClosureTarget, Published};
use crate::compact::patch::Error as PreparationError;
use crate::vm::{Argument, Fault, RuntimeLimits, Value, Vm, publication::SharedProgram};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    patch::{Error as PatchError, Function, Part, Patch},
    program::{
        CompactFunction, CompactModule, CompactProgram, CompactTarget, ConstantOperand, ModuleRef,
        Origin, PcOrigin, TypedConstant,
        contract::{BodyRole, Export, ExportTarget, Row},
    },
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    wire,
    word::{
        Opcode, Operands, ResultSlot, decode_at, encode,
        read::{Dispatch, InstructionWords},
    },
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{env, fs, path::Path, ptr, sync::Arc};

pub(crate) fn empty_product(name: &str) -> CompactProgram {
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![CompactModule {
            realization_of: None,
            identity: ModuleIdentity::single_file(name),
            dependencies: Vec::new(),
            layouts: vec![],
            interfaces: vec![],
            exports: vec![],
            structures: Vec::new(),
            enumerations: Vec::new(),
            constants: Vec::new(),
            statics: Vec::new(),
            vtables: Vec::new(),
            native_imports: Vec::new(),
            host_fields: Vec::new(),
        }],
        functions: Vec::new(),
        entry: None,
        source_manifest: None,
        reflection: None,
        reload: Some(Default::default()),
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
    let index = program.functions.len();
    program.functions.push(CompactFunction {
        identity,
        signature,
        refs: Vec::new(),
        scalars: Vec::new(),
        max_out_refs: 0,
        max_out_scalars: 0,
        role: BodyRole::Ordinary,
        access: Visibility::Private,
        words: Vec::new(),
        switches: Vec::new(),
        interface_calls: Vec::new(),
        debug: Default::default(),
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
    root: &mut super::ProgramImage,
    body: super::BodyIndex,
    tag: u16,
    counts: [usize; 2],
) {
    let active = root.active_funcs.get_mut(body.index() as usize).unwrap();
    root.addresses.edit_fixture(&mut active.target, |target| {
        // The mock participates in native reservation lookup without
        // installing executable code or a second owner of its unit.
        target.address = super::BodyAddress::Native(target.active_index());
        target.closure_tag = Some(super::Tag::fixture(tag));
        target.closure_captures = Some(counts);
    });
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
    program.entry = Some(FunctionRef::new(entry));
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

pub(crate) fn source_free_product(
    emitted: CompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let verified = VerifiedCompactProgram::new(emitted, cancel).unwrap();
    let files = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_packages(cancel)
        .unwrap();
    let (root, companions) = files.split_first().unwrap();
    let dependencies: Vec<_> = companions.iter().map(|p| p.bytes.as_slice()).collect();
    let (verified, attachment) =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, cancel)
            .unwrap()
            .into_parts();
    assert!(attachment.is_none());
    verified
}

/// Run source preparation natively when the isolated checker stages inputs.
/// Miri receives the exact bytes through compilation and performs its own
/// decode. Direct test invocations can still compile the fixture normally.
pub(crate) fn miri_fixture(
    filename: &str,
    staged: Option<&str>,
    prepare: impl FnOnce() -> CompactProgram,
    cancel: &CancellationToken,
) -> CompactProgram {
    if cfg!(miri) {
        if let Some(encoded) = staged {
            let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
            assert!(remainder.is_empty(), "invalid staged fixture encoding");
            let bytes: Vec<_> = pairs
                .iter()
                .map(|digits| u8::from_str_radix(str::from_utf8(digits).unwrap(), 16).unwrap())
                .collect();
            return wire::decode(&bytes, cancel).expect("decode staged Miri fixture");
        }
        assert!(
            option_env!("KAGARI_MIRI_STAGED").is_none(),
            "missing staged Miri fixture {filename}"
        );
        return prepare();
    }
    let draft = prepare();
    if let Some(directory) = env::var_os("KAGARI_MIRI_FIXTURES") {
        let bytes = wire::encode(&draft, cancel).expect("encode staged Miri fixture");
        fs::write(Path::new(&directory).join(filename), bytes).expect("write staged Miri fixture");
    }
    draft
}

pub(crate) fn wire_draft(program: CompactProgram) -> CompactProgram {
    let cancel = CancellationToken::default();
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
    let first = Published::link(verify(initial), &cancel).unwrap();
    let next = calling_product(i32_constant(-19), true);
    let extra = next.functions[1].identity.clone();
    let second = patch::prepare(&first, &patch::bodies(&first, next), &cancel).unwrap();

    let entry = first.revision.entry().unwrap();
    assert_eq!(second.next.revision.entry(), Some(entry));
    let slot = first.function_ref(&helper).unwrap();
    assert_eq!(second.next.function_ref(&helper), Some(slot));
    assert_eq!(second.next.function_ref(&extra), Some(FunctionRef::new(2)));
    for image in [&first.revision, &second.next.revision] {
        let caller = image.function(entry).unwrap();
        let call = caller.instruction(0);
        assert_eq!(call.opcode(), Opcode::CallDirect);
        assert_eq!(call.script_target() as usize, slot.index());
        assert_eq!(call.direct_result(), Some(ResultSlot::Scalar(0)));
        assert_eq!(call.next_pc(0), 2);
        assert!(caller.park(caller.entry_pc).is_none());
        assert_eq!(caller.packed_instructions().count(), 2);
        assert_eq!(caller.word_pc(caller.entry_pc.next()), 2);
    }
    let old_body = first.revision.function(slot).unwrap();
    let new_body = second.next.revision.function(slot).unwrap();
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
    assert_eq!(new_body.symbols.origin(4), None);

    let retired = Arc::downgrade(&first.revision);
    drop(first);
    assert!(retired.upgrade().is_none());
    assert_eq!(
        second
            .next
            .revision
            .function(slot)
            .unwrap()
            .constant_bits(0),
        Some(-19_i64 as u64)
    );
}

/// For independently edited instruction streams that keep installed operand
/// identities but reorder their local tables. Supply no defining rows.
pub(crate) fn with_operands(base: &Published, draft: CompactProgram) -> Patch {
    let mut parts = Vec::new();
    for (owner, module) in draft.modules.iter().enumerate() {
        assert!(module.statics.is_empty());
        let mut part = Part::new(module.identity.clone());
        part.module.structures = module.structures.clone();
        part.module.enumerations = module.enumerations.clone();
        part.module.host_fields = module.host_fields.clone();
        part.import_refs = module
            .native_imports
            .iter()
            .map(|import| import.instance.clone())
            .collect();
        part.row_refs = (0..module.vtables.len())
            .map(|index| {
                let (_, table) = draft
                    .dispatch(Row::new(ModuleRef::new(owner), index))
                    .unwrap();
                (table.receiver.clone(), Ty::interface(table.view.clone()))
            })
            .collect();
        parts.push(part);
    }
    let mut patch = patch::bodies(base, draft);
    for (part, original) in parts.iter_mut().zip(patch.modules) {
        part.module.constants = original.module.constants;
    }
    patch.modules = parts;
    patch
}

pub(crate) fn rejected(base: &Published, patch: &Patch, rule: Rule, reason: &str) {
    let error = patch::prepare(base, patch, &CancellationToken::default()).unwrap_err();
    let PreparationError::Patch(PatchError::Verify(VerifyError::InvalidProduct {
        rule: actual,
        reason: message,
        ..
    })) = error
    else {
        panic!("unexpected failure: {error}")
    };
    assert_eq!((actual, message), (rule, reason));
}

#[test]
fn staging_requires_the_exact_base_for_publication() {
    let cancel = CancellationToken::default();
    let first = Published::link(verify(empty_product("first")), &cancel).unwrap();
    let shared = SharedProgram::new(first.clone());
    let update = Patch::default();
    let winner = patch::prepare(&first, &update, &cancel).unwrap();
    shared.publish(winner).unwrap();
    let winner = shared.committed();
    // Preparation can finish after the selected publication was superseded.
    let stale = patch::prepare(&first, &update, &cancel).unwrap();
    assert_eq!(stale.next.revision.epoch(), winner.revision.epoch());
    assert_eq!(stale.base_image_id, first.revision.image_id());
    assert!(matches!(shared.publish(stale), Err(Fault::StaleImage)));
    let separate = Published::link(verify(empty_product("first")), &cancel).unwrap();
    assert!(matches!(
        shared.publish(patch::prepare(&separate, &update, &cancel).unwrap()),
        Err(Fault::StaleImage)
    ));
    let foreign = Patch {
        modules: vec![Part::new(ModuleIdentity::single_file("other"))],
        ..Patch::default()
    };
    rejected(&winner, &foreign, Rule::Link, "unknown patch owner");
    assert!(Arc::ptr_eq(&shared.snapshot(), &winner.revision));
    let third = patch::prepare(&shared.committed(), &update, &cancel).unwrap();
    assert_eq!(third.base_image_id, winner.revision.image_id());
    shared.publish(third).unwrap();
}

#[test]
fn replacement_preserves_slot_shape_and_omission_retains_the_exact_body() {
    let cancel = CancellationToken::default();
    let initial = calling_product(i32_constant(-7), false);
    let helper = initial.functions[1].identity.clone();
    let first = Published::link(verify(initial.clone()), &cancel).unwrap();
    let slot = first.function_ref(&helper).unwrap();
    let changed = calling_product(
        TypedConstant {
            ty: BuiltinType::I64,
            value: ConstantOperand::I64(-7),
        },
        true,
    );
    rejected(
        &first,
        &patch::bodies(&first, changed),
        Rule::Update,
        "replacement contract",
    );
    let mut missing = initial;
    missing.functions.pop();
    let caller = &mut missing.functions[0];
    caller.words.clear();
    caller.debug = Default::default();
    emit(caller, Opcode::ReturnUnit, Operands::None);
    let next = patch::prepare(&first, &patch::bodies(&first, missing), &cancel).unwrap();
    assert_eq!(next.next.function_ref(&helper), Some(slot));
    assert!(ptr::eq(
        first.revision.function(slot).unwrap(),
        next.next.revision.function(slot).unwrap()
    ));
}

const INTERFACES: &str = include_str!("../../tests/fixtures/compact-kernel-interfaces.kgr");

pub(crate) fn authored(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    wire_draft(fresh(uri, source, cancel))
}

fn fresh(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    let file = Arc::new(SourceFile::new(uri, source));
    let root = file.id();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    compact_emit::emit(&mir, cancel).unwrap()
}

#[test]
fn named_value_keeps_boxed_arguments_and_results_after_its_constructor_disappears() {
    const SOURCE: &str = include_str!("../../tests/fixtures/compact-named-pairs.kgr");
    let cancel = CancellationToken::default();
    let uri = "compact-named-pairs.kgr";
    let program = authored(uri, SOURCE, &cancel);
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
    let mut prior = SOURCE.to_owned();
    for delta in [2, 3] {
        let changed = redirected.replace("n + 1", &format!("n + {delta}"));
        if delta == 3 {
            let fresh = projection::link_projected(
                VerifiedCompactProgram::new(authored(uri, &changed, &cancel), &cancel).unwrap(),
                &cancel,
            )
            .unwrap();
            let body = fresh
                .revision
                .function(fresh.function_ref(&shift).unwrap())
                .unwrap();
            assert_eq!(body.transport().0.len(), 1);
            assert_eq!(body.native_result(), Some(body.transport().0[0]));
        }
        let next = patch::edit(&shared.committed(), uri, &prior, &changed, &cancel);
        prior = changed;
        assert_eq!(next.next.function_ref(&shift), Some(slot));
        let body = next.next.revision.function(slot).unwrap();
        assert!(body.transport().0.is_empty());
        assert!(body.native_result().is_none());
        shared.publish(next).unwrap();
    }
    assert!(matches!(actor.run_named(&invoke, &args, &cancel).unwrap(),
        Value::Scalar(value) if value == input + 3));
}

fn method(program: &CompactProgram, interface: &str) -> ConcreteFunctionIdentity {
    let module = &program.modules[program.root.index()];
    let table = module
        .vtables
        .iter()
        .filter_map(|entry| entry.definition())
        .find(|def| def.view.declaration.name() == Some(interface))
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
        Published::link(VerifiedCompactProgram::new(old, &cancel).unwrap(), &cancel).unwrap();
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
    // Check the independent full producer and the sparse source edit.
    let next = authored(uri, &reordered, &cancel);
    assert_eq!(method(&next, "Read"), read);
    assert_eq!(method(&next, "Other"), other);
    let candidate = patch::edit(&initial, uri, &source, &reordered, &cancel);
    assert_eq!(
        candidate.next.revision.resolve_named(&bound_read),
        initial.revision.resolve_named(&bound_read)
    );
    assert_eq!(
        candidate.next.revision.resolve_named(&bound_other),
        initial.revision.resolve_named(&bound_other)
    );
    assert_eq!(
        candidate.next.function_ref(&other),
        initial.function_ref(&other)
    );
    assert_eq!(
        candidate.next.function_ref(&read),
        initial.function_ref(&read)
    );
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
fn public_methods_preserve_the_receiver_protocol_across_coalesced_impls() {
    const FIRST: &str = "impl Counter {\n    pub fn first(self) -> i32 { self.value }\n}\n";
    const SECOND: &str = "impl Counter {\n    pub fn second(self) -> i32 { self.value }\n}\n";
    let cancel = CancellationToken::default();
    let uri = "compact-reload-coalesced-headers.kgr";
    let source = format!("{INTERFACES}\n{FIRST}\n{SECOND}");
    let old = authored(uri, &source, &cancel);
    let second = old
        .functions
        .iter()
        .find(|f| f.identity.declaration.name() == Some("second"))
        .unwrap()
        .identity
        .clone();
    let mut owner = Part::new(old.modules[0].identity.clone());
    let mut member = old.modules[0]
        .exports
        .iter()
        .find(|item| item.name == "first")
        .unwrap()
        .clone();
    let ExportTarget::Member {
        receiver,
        has_receiver,
        target,
        ..
    } = &mut member.target
    else {
        panic!("expected a method")
    };
    assert!(*has_receiver);
    *has_receiver = false;
    let CompactTarget::Function(id) = target else {
        panic!("expected a script method")
    };
    let first = old.functions[id.index()].identity.clone();
    *id = FunctionRef::new(0);
    let receiver = receiver.clone();
    owner.module.exports.push(member);
    let initial = Published::link(verify(old), &cancel).unwrap();
    let change = Patch {
        modules: vec![owner],
        functions: vec![Function::Reference(first)],
        ..Patch::default()
    };
    rejected(
        &initial,
        &change,
        Rule::Update,
        "installed export collision",
    );
    let next = patch::prepare(&initial, &Patch::default(), &cancel).unwrap();
    assert!(
        next.next
            .directory()
            .unwrap()
            .exports_member(&receiver, "second", &[])
    );
    assert_eq!(
        next.next.function_ref(&second).unwrap(),
        initial.function_ref(&second).unwrap()
    );
}

#[test]
fn a_binding_from_a_losing_candidate_cannot_enter_the_winners_new_slot() {
    let cancel = CancellationToken::default();
    let initial = Published::link(verify(empty_product("sibling-bindings")), &cancel).unwrap();
    let shared = Arc::new(SharedProgram::new(initial));
    let prepare = |name| {
        let mut program = empty_product("sibling-bindings");
        let slot = add_body(&mut program, name, Ty::builtin(BuiltinType::Unit));
        emit(
            &mut program.functions[slot],
            Opcode::ReturnUnit,
            Operands::None,
        );
        let identity = program.functions[slot].identity.clone();
        let base = shared.committed();
        let candidate = patch::prepare(&base, &patch::bodies(&base, program), &cancel).unwrap();
        let slot = candidate.next.function_ref(&identity).unwrap();
        let binding = candidate.next.bind_named(&identity).unwrap();
        (candidate, slot, binding)
    };
    let (loser, left_slot, left) = prepare("left");
    let (winner, right_slot, right) = prepare("right");
    assert_eq!(left_slot, right_slot);
    let mut dedicated = Vm::dedicated(winner.next.revision.clone(), RuntimeLimits::default());
    assert!(
        matches!(dedicated.run_named(&left, &[], &cancel), Err(error) if matches!(error.fault, Fault::InvalidHandle))
    );
    shared.publish(winner).unwrap();
    assert!(matches!(shared.publish(loser), Err(Fault::StaleImage)));
    let mut vm = Vm::actor(shared, RuntimeLimits::default());
    assert!(
        matches!(vm.run_named(&left, &[], &cancel), Err(error) if matches!(error.fault, Fault::InvalidHandle))
    );
    assert!(matches!(
        vm.run_named(&right, &[], &cancel).unwrap(),
        Value::Unit
    ));
}

#[test]
fn binary_replacement_has_no_obligation_for_uninstantiated_private_declarations() {
    let cancel = CancellationToken::default();
    let uri = "compact-unused-contract.kgr";
    let baseline = format!(
        "{INTERFACES}\nstruct Dormant<T> {{ val value: T }}\nfn dormant<T>(value: T) -> T {{ value }}\n"
    );
    let product = authored(uri, &baseline, &cancel);
    assert!(
        !product
            .functions
            .iter()
            .any(|body| body.identity.declaration.name() == Some("dormant"))
    );
    let initial = Published::link(
        VerifiedCompactProgram::new(product, &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let changed = baseline
        .replace("struct Dormant<T> { val value: T }", "")
        .replace("value: T", "value: i32")
        .replace("-> T { value }", "-> i32 { value }");
    // Independent input has no source baseline. Only concrete applications
    // can participate in the installed contract.
    let update = with_operands(&initial, authored(uri, &changed, &cancel));
    let next = patch::prepare(&initial, &update, &cancel).unwrap();
    assert_eq!(next.next.revision.epoch(), initial.revision.epoch() + 1);
}

#[test]
fn cyclic_module_aliases_can_be_added_without_redirecting_a_published_path() {
    let cancel = CancellationToken::default();
    let mut old = empty_product("compact-public-paths");
    old.modules.extend(empty_product("old-namespace").modules);
    old.modules.extend(empty_product("new-namespace").modules);
    old.modules[0]
        .dependencies
        .extend([ModuleRef::new(1), ModuleRef::new(2)]);
    let root = old.modules[0].identity.clone();
    old.modules[1].identity = root.child("original").unwrap();
    old.modules[2].identity = root.child("replacement").unwrap();
    old.modules[0].exports.push(Export {
        name: "api".into(),
        target: ExportTarget::Module(ModuleRef::new(1)),
    });
    old.modules[2].exports.push(Export {
        name: "inner".into(),
        target: ExportTarget::Module(ModuleRef::new(2)),
    });
    old.modules[1].exports.push(Export {
        name: "inner".into(),
        target: ExportTarget::Module(ModuleRef::new(1)),
    });
    let initial = Published::link(verify(old.clone()), &cancel).unwrap();
    // Both cycles expose inner repeatedly. An existing module path still
    // identifies one exact namespace.
    let mut patch = Patch {
        modules: old
            .modules
            .iter()
            .map(|m| Part::new(m.identity.clone()))
            .collect(),
        ..Patch::default()
    };
    patch.modules[0].module.exports.push(Export {
        name: "api".into(),
        target: ExportTarget::Module(ModuleRef::new(2)),
    });
    rejected(&initial, &patch, Rule::Update, "installed export collision");
    patch.modules[0].module.exports[0].name = "alternate".into();
    let added = patch::prepare(&initial, &patch, &cancel).unwrap();
    let directory = added.next.directory().unwrap();
    assert!(directory.exports_module(&root, "api"));
    assert!(directory.exports_module(&root, "alternate"));
    for module in &old.modules[1..] {
        assert!(directory.exposed(&module.identity));
        assert!(directory.exports_module(&module.identity, "inner"));
    }
    patch.modules[0].module.exports.clear();
    patch.modules[2].module.exports.push(Export {
        name: "inner".into(),
        target: ExportTarget::Module(ModuleRef::new(1)),
    });
    // A module can expose its own namespace but cannot borrow root's imports.
    rejected(
        &added.next,
        &patch,
        Rule::Link,
        "unavailable or private export",
    );
}

#[test]
fn same_signature_cannot_redirect_an_alias_but_a_new_path_can_use_the_other_body() {
    let cancel = CancellationToken::default();
    let mut draft = empty_product("compact-public-function-alias");
    let i32_ty = Ty::builtin(BuiltinType::I32);
    for (name, value) in [("original", 11), ("replacement", 22)] {
        let slot = add_body(&mut draft, name, i32_ty.clone());
        draft.functions[slot].access = Visibility::Public;
        let body = &mut draft.functions[slot];
        body.scalars.push(SlotType::Value(i32_ty.clone()));
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
        emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    }
    let [old, new] = [0, 1].map(|slot| draft.functions[slot].identity.clone());
    draft.modules[0].exports.push(Export {
        name: "alias".into(),
        target: ExportTarget::Function(FunctionRef::new(0)),
    });
    let initial = Published::link(verify(draft.clone()), &cancel).unwrap();
    let retained = initial.bind_named(&old).unwrap();
    let mut owner = Part::new(draft.modules[0].identity.clone());
    owner
        .module
        .exports
        .push(draft.modules[0].exports[0].clone());
    let mut patch = Patch {
        modules: vec![owner],
        functions: vec![Function::Reference(new)],
        ..Patch::default()
    };
    rejected(&initial, &patch, Rule::Update, "installed export collision");
    patch.modules[0].module.exports[0].name = "added".into();
    let next = patch::prepare(&initial, &patch, &cancel).unwrap();
    let fresh = next.next.bind_export("added").unwrap();
    let alias = next.next.bind_export("alias").unwrap();
    assert_eq!(
        next.next.revision.resolve_named(&alias),
        next.next.revision.resolve_named(&retained)
    );
    let shared = Arc::new(SharedProgram::new(initial));
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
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
fn unused_sibling_locals_can_become_active_then_change_independently() {
    let cancel = CancellationToken::default();
    let uri = "compact-kernel-ambiguous-reload.kgr";
    let source = include_str!("../../tests/fixtures/compact-kernel-ambiguous-reload.kgr");
    let draft = authored(uri, source, &cancel);
    let linked = Published::link(verify(draft), &cancel).unwrap();
    let used = source.replace("10", "local()").replace("20", "local()");
    let active = patch::edit(&linked, uri, source, &used, &cancel).next;
    let replacement = used
        .replace("flag", "enabled")
        .replace("            2", "            3");
    let update = patch::bodies(&active, authored(uri, &replacement, &cancel));
    let changed_body = patch::prepare(&active, &update, &cancel).unwrap();
    let choose = linked.bind_export("choose").unwrap();
    for (stage, yes, no) in [
        (&linked, 10, 20),
        (&active, 1, 2),
        (&changed_body.next, 1, 3),
    ] {
        let mut vm = Vm::dedicated(stage.revision.clone(), RuntimeLimits::default());
        for (flag, expected) in [(1, yes), (0, no)] {
            assert!(
                matches!(vm.run_named(&choose, &[Argument::Scalar(flag)], &cancel).unwrap(), Value::Scalar(value) if value == expected)
            );
        }
    }
    let changed = source
        .replace("flag", "enabled")
        .replace("local()", "nested()");
    let update = patch::bodies(&linked, authored(uri, &changed, &cancel));
    let renamed = patch::prepare(&linked, &update, &cancel).unwrap();
    assert_eq!(
        renamed.next.revision.resolve_named(&choose),
        linked.revision.resolve_named(&choose)
    );
}

#[test]
fn reassigning_a_modules_realization_package_fails_publication() {
    let cancel = CancellationToken::default();
    let mut old = empty_product("compact-realization-reload");
    let mut bound = empty_product("compact-realization-bound").modules.remove(0);
    bound.identity = ModuleIdentity::root(PackageId::new("binding"))
        .child("bound")
        .unwrap();
    // The directory binds a separate binding namespace to the root package,
    // as an independent producer of a multi-package delivery may re-emit it.
    bound.realization_of = Some(old.modules[0].identity.package().clone());
    old.modules[0].dependencies.push(ModuleRef::new(1));
    old.modules.push(bound);
    let initial = Published::link(verify(old.clone()), &cancel).unwrap();
    let mut moved = Part::new(old.modules[1].identity.clone());
    moved.module.realization_of = Some(PackageId::new("moved"));
    let patch = Patch {
        modules: vec![moved],
        ..Patch::default()
    };
    rejected(
        &initial,
        &patch,
        Rule::Link,
        "patch owner or dependency change",
    );
}

#[test]
fn a_published_view_preserves_slot_keys_before_its_first_table() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../tests/fixtures/compact-uninhabited.kgr");
    let compile = |text| authored("compact-uninhabited.kgr", text, &cancel);
    let initial = compile(source);
    assert!(
        initial
            .modules
            .iter()
            .all(|module| module.vtables.is_empty())
    );
    assert!(
        initial
            .functions
            .iter()
            .any(|body| !body.interface_calls.is_empty())
    );
    let linked = Published::link(verify(initial), &cancel).unwrap();
    let changed = source.replace("snapshot", "different");
    let candidate = compile(&changed);
    Published::link(verify(candidate.clone()), &cancel).unwrap();
    let owner = &candidate.modules[candidate.root.index()];
    let mut part = Part::new(owner.identity.clone());
    let changed = owner
        .interfaces
        .iter()
        .find(|view| view.interface.declaration.name() == Some("Read"))
        .unwrap();
    assert!(
        changed
            .methods
            .iter()
            .any(|method| method.symbol == "different")
    );
    part.module.interfaces.push(changed.clone());
    let patch = Patch {
        modules: vec![part],
        ..Patch::default()
    };
    rejected(
        &linked,
        &patch,
        Rule::Update,
        "installed view or new interface",
    );
}

#[test]
fn full_script_addresses_preserve_binding_result_tail_and_origin() {
    let last = u32::MAX;
    let closure = encode(
        Opcode::MakeClosure,
        Operands::MakeClosure {
            ref_base: 0,
            scalar_base: 0,
            dst: 256,
            target: 0,
        },
    )
    .unwrap();
    let mut make = InstructionWords::at(closure.as_words(), 0)
        .unwrap()
        .resolve();
    for target in [
        ClosureTarget::Exact(BodyIndex::new(last)),
        ClosureTarget::Named(FunctionRef::new(last as usize)),
    ] {
        target.bind(&mut make);
        assert_eq!(ClosureTarget::decode(make), target);
        assert_eq!(make.original_opcode(), Opcode::MakeClosure);
        assert_eq!(make.next_pc(0), 3);
    }

    let call = encode(
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(256),
            target: 0,
        },
    )
    .unwrap();
    let mut record = InstructionWords::at(call.as_words(), 0).unwrap().resolve();
    record.relocate_script_target(last);
    assert!(!record.is_self_tail());
    record.certify_self_tail();
    record.shift_native_inputs(decode_at(call.as_words(), 0).unwrap(), 256, 257, 1);
    assert!(record.is_self_tail());
    assert_eq!(record.direct_result(), Some(ResultSlot::Scalar(257)));
    assert_eq!(record.script_target(), last);
    record.replace_action(Dispatch::Word(Opcode::JumpBack), [0; 3], 1);
    assert_eq!(record.original_opcode(), Opcode::CallDirect);
    assert_eq!(record.next_pc(0), 3);
}
