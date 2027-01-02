#![cfg(all(feature = "source", feature = "jit", not(target_family = "wasm")))]

#[path = "support/edit.rs"]
mod edit;
#[path = "support/patch.rs"]
mod patch;

#[path = "compact_jit/callbacks.rs"]
mod callbacks;
#[path = "compact_jit/derive.rs"]
mod derive;
#[cfg(feature = "stdlib")]
#[path = "compact_jit/effect_calls.rs"]
mod effect_calls;
#[path = "compact_jit/entry.rs"]
mod entry;
#[path = "compact_jit/fields.rs"]
mod fields;
#[path = "compact_jit/host.rs"]
mod host;
#[path = "compact_jit/materialization.rs"]
mod materialization;
#[path = "compact_jit/pending.rs"]
mod pending;
#[path = "compact_jit/reference_calls.rs"]
mod reference_calls;
#[path = "compact_jit/scalar_calls.rs"]
mod scalar_calls;
#[path = "compact_jit/scalar_cfg.rs"]
mod scalar_cfg;
#[path = "support/scratch.rs"]
mod scratch;
#[path = "compact_jit/text.rs"]
mod text;
#[path = "compact_jit/tiered.rs"]
mod tiered;
#[path = "compact_jit/variants.rs"]
mod variants;
#[cfg(feature = "stdlib")]
#[path = "compact_jit/workloads.rs"]
mod workloads;

use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Directory, Function, Part, Patch},
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Opcode},
};
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_exec::{
    ids::FunctionRef,
    jit::{COUNT_PRIVATE_ENTRIES, JitBody, JitImage, JitTargets},
};
use kagari_mir::passes::{OptLevel, PassOptions};
use kagari_runtime::{
    compact::{
        Engine, ErrorSource, LinkError, Program, ReflectionAccessError, Runtime, RuntimeLimits,
        TypedFunc,
        jit::{EntryRejection, JitPreparation, JitPreparationError},
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use std::{collections::HashSet, sync::Arc};

const DATA: &str = include_str!("../../../benchmarks/suites/matched/micro_ops/data.kgr");
const MICRO_N: u64 = 259; // Wrap the 256-slot array and exercise both propagation branches.
const MIXED_URI: &str = "memory:///reference-mixed.kgr";
const MIXED: &str = include_str!("fixtures/embedding/jit/reference-mixed.kgr");
const URI: &str = "memory:///jit-scalar.kgr";
const BEFORE: &str = include_str!("fixtures/embedding/jit/scalar-before.kgr");
const AFTER: &str = include_str!("fixtures/embedding/jit/scalar-after.kgr");
const EFFECTFUL: &str = include_str!("fixtures/embedding/jit/effectful-entry.kgr");

fn source_expression<'a>(site: &ErrorSource, file: &str, text: &'a str) -> &'a str {
    assert_eq!(site.uri(), file);
    let span = site.span();
    &text[span.start as usize..span.end as usize]
}

/// A private call starts another machine entry without entering through Runtime.
fn counted_entries(runtime: u64, physical: u64) -> u64 {
    if COUNT_PRIVATE_ENTRIES {
        physical
    } else {
        runtime
    }
}

/// Assert the canonical route and warm its windows before measuring
/// the same operation with substitution enabled.
fn warm_inline_call(
    actor: &mut Runtime,
    function: TypedFunc<(), i32>,
    cancel: &CancellationToken,
    name: &str,
    expected: i32,
    entries: u64,
) {
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor.call_with_cancel(function, (), cancel).unwrap(),
        expected,
        "{name}"
    );
    let counts = actor.take_backend_observation().unwrap();
    actor.set_public_jit_entries(false);
    assert_eq!(
        (counts.interpreted, counts.jit, counts.aot),
        (0, entries, 0),
        "{name}"
    );
}

fn release_lowering(cancel: &CancellationToken) -> MirLoweringOptions {
    MirLoweringOptions {
        optimization: PassOptions {
            level: OptLevel::Release,
        },
        cancel: cancel.clone(),
        ..Default::default()
    }
}

fn compile(uri: &str, source: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap_or_else(|error| panic!("check {uri}: {error}"));
    prepare(&checked, &release_lowering(cancel))
        .unwrap_or_else(|error| panic!("prepare {uri}: {error}"))
}

/// Omit one projected body deliberately so tests of mixed execution
/// stay independent of which instructions the compiler supports.
struct Omit(FunctionRef);

// SAFETY: the sparse image preserves all indices and compiles the exact
// original bodies except for the uncompiled slot. Cranelift owns the code.
unsafe impl JitPreparation for Omit {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let mut sparse = bodies.to_vec();
        assert!(sparse[self.0.index()].take().is_some());
        CraneliftBackend::for_host()
            .unwrap()
            .compile_jit(&sparse, targets, cancel)
            .map_err(|e| JitPreparationError::Compile(format!("{e:?}")))
    }
}

fn mixed_engine(engine: Engine, product: &VerifiedCompactProgram, name: &str) -> Engine {
    engine.with_jit(JitMode::Eager, Arc::new(Omit(function_ref(product, name))))
}

fn link_jit(product: VerifiedCompactProgram, cancel: &CancellationToken) -> Program {
    with_jit(core_engine(cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .link(product, cancel)
        .unwrap()
}

fn function_ref(product: &VerifiedCompactProgram, name: &str) -> FunctionRef {
    let draft = product.program();
    let root = &draft.modules[draft.root.index()].identity;
    let index = draft
        .functions
        .iter()
        .position(|body| {
            let declaration = &body.identity.declaration;
            declaration.module() == root && declaration.name() == Some(name)
        })
        .unwrap_or_else(|| panic!("missing fixture body {name}"));
    FunctionRef::new(index)
}

/// The direct native fixtures call at the start of the outgoing
/// banks. Their callees reuse those windows, with no VM components.
fn scratch_for(product: &VerifiedCompactProgram, chain: &[&str]) -> RuntimeLimits {
    let (mut refs, mut scalars) = (0, 0);
    let (mut root_end, mut scalar_end) = (0, 0);
    for &name in chain {
        let body = product
            .program()
            .functions
            .iter()
            .find(|f| f.identity.declaration.name() == Some(name))
            .unwrap_or_else(|| panic!("missing fixture body {name}"));
        refs += body.refs.len();
        scalars += body.scalars.len();
        root_end = root_end.max(refs + usize::from(body.max_out_refs));
        scalar_end = scalar_end.max(scalars + usize::from(body.max_out_scalars));
    }
    scratch::limits(chain.len(), [root_end, scalar_end])
}

fn instructions<'a>(product: &'a VerifiedCompactProgram, name: &str) -> &'a [DecodedInstruction] {
    product.instructions(function_ref(product, name)).unwrap()
}

fn opcode_pc(product: &VerifiedCompactProgram, name: &str, opcode: Opcode) -> usize {
    instructions(product, name)
        .iter()
        .find(|op| op.opcode == opcode)
        .unwrap_or_else(|| panic!("{name} did not lower to {opcode:?}"))
        .start_pc
}

#[test]
fn typed_jit_handle_selects_compiled_bodies_through_both_update_routes() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, BEFORE))
        .unwrap();
    let lowering = Default::default();
    let original = prepare(&checked, &lowering).unwrap();
    opcode_pc(&original, "formatted_lookup", Opcode::FormatBuiltin);
    let draft = original.program().clone();
    let reference = core_engine(&cancel)
        .unwrap()
        .link(
            VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    let mut interpreter = reference.runtime(Default::default());
    let interpreted_step = reference.bind::<(i32, i32), i32>("step").unwrap();

    let engine = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .require_jit_entry();
    let program = engine.link(original, &cancel).unwrap().into_shared();
    let step = program.bind::<(i32, i32), i32>("step").unwrap();
    let mut actor = program.runtime(Default::default());
    let entries = actor.jit_entries();

    assert_eq!(actor.call_with_cancel(step, (-10, 3), &cancel).unwrap(), -7);
    assert_eq!(actor.jit_entries(), entries + 1);

    let inputs = (i32::MAX, 1);
    let native = actor.call_with_cancel(step, inputs, &cancel).unwrap_err();
    let interpreted = interpreter
        .call_with_cancel(interpreted_step, inputs, &cancel)
        .unwrap_err();
    assert_eq!(actor.jit_entries(), entries + 2);
    assert_eq!(interpreter.jit_entries(), 0);
    assert_eq!(native.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(native.kind(), interpreted.kind());
    let native = native.location().unwrap();
    let interpreted = interpreted.location().unwrap();
    assert_eq!(native.function(), interpreted.function());
    assert_eq!(native.word_pc(), interpreted.word_pc());

    edit::editor(&checked, &lowering)(&program, AFTER);
    assert_eq!(
        actor.call_with_cancel(step, (-10, 3), &cancel).unwrap(),
        -13
    );
    assert_eq!(actor.jit_entries(), entries + 3);

    let index = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("step"))
        .unwrap();
    let (patch, owners) = patch::replacement(&draft, index, &cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), &cancel)
        .unwrap();
    let update = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, &cancel)
        .unwrap();
    program.publish(update).unwrap();
    assert_eq!(actor.call_with_cancel(step, (-10, 3), &cancel).unwrap(), -7);
    assert_eq!(actor.jit_entries(), entries + 4);

    let wide = program.bind::<(i64, i64), i64>("wide_add").unwrap();
    let flag = program.bind::<(bool,), bool>("bool_identity").unwrap();
    let unit = program.bind::<((),), ()>("unit_identity").unwrap();
    let mixed = program
        .bind::<(bool, i64, f64, ()), f64>("other_scalars")
        .unwrap();
    assert_eq!(
        actor
            .call_with_cancel(wide, (i64::MIN, 1), &cancel)
            .unwrap(),
        i64::MIN + 1
    );
    assert!(actor.call_with_cancel(flag, (true,), &cancel).unwrap());
    actor.call_with_cancel(unit, ((),), &cancel).unwrap();
    let float = actor
        .call_with_cancel(mixed, (true, 3, -0.0, ()), &cancel)
        .unwrap();
    assert_eq!(float.to_bits(), (-0.0f64).to_bits());
    assert_eq!(actor.jit_entries(), entries + 8);
}

#[test]
fn native_struct_fields_follow_allocation_epochs_across_publication_and_gc() {
    const SOURCE: &str =
        include_str!("../../kagari-runtime/tests/fixtures/compact-kernel-value-reflection.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-struct.kgr", SOURCE, &cancel);
    let constructor = opcode_pc(&product, "fresh", Opcode::MakeStruct);
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let check = program.bind::<(), i32>("check").unwrap();
    let ty = "PublicCounter";
    let saved = program.bind_struct_as::<()>("saved", ty, &[]).unwrap();
    let fresh = program.bind_struct_as::<()>("fresh", ty, &[]).unwrap();
    let count = || program.bind_struct_field::<i32>(ty, &[], "count").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..RuntimeLimits::default()
    });
    let field0 = count();
    let build = program
        .bind_struct_as::<()>("build_saved", ty, &[])
        .unwrap();
    drop(actor.call_struct_with_cancel(&build, (), &cancel).unwrap());
    actor.start_backend_observation();
    drop(actor.call_struct_with_cancel(&build, (), &cancel).unwrap());
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (1, 0));

    // Only check changes. Both fresh calls use the original constructor.
    let publish = |actor: &mut Runtime, extra| {
        let source = SOURCE.replace(
            "SAVED.count + SAVED.secret_number",
            &format!("SAVED.count + SAVED.secret_number + {extra}"),
        );
        let updated = compile("memory:///jit-struct.kgr", &source, &cancel);
        let mut body = updated
            .function(function_ref(&updated, "check"))
            .unwrap()
            .clone();
        body.debug = Default::default();
        let owner = body.identity.module().clone();
        let mut part = Part::new(owner.clone());
        let module = &updated.program().modules[updated.program().root.index()];
        part.module.constants = module.constants.clone();
        part.module.structures = module.structures.clone();
        part.cell_refs = module
            .statics
            .iter()
            .map(|cell| Directory::cell_key(&cell.contract.declaration, &cell.arguments).unwrap())
            .collect();
        let patch = Patch {
            modules: vec![part],
            functions: vec![Function::Replace(body)],
            ..Default::default()
        };
        let base = program.patch_base();
        let bytes = patch
            .encode(base.directory().unwrap().predecessor(), &cancel)
            .unwrap();
        let next = base
            .prepare_bytes(&bytes, &HashSet::from([owner]), &cancel)
            .unwrap();
        program.publish(next).unwrap();
        // Warm the page before the unobserved constructor can reserve a slot.
        drop(actor.call_struct_with_cancel(&fresh, (), &cancel).unwrap());
        let before = actor.jit_entries();
        let object = actor.call_struct_with_cancel(&fresh, (), &cancel).unwrap();
        assert_eq!(actor.jit_entries() - before, 1);
        (object, count())
    };
    let (first, field1) = publish(&mut actor, 1);
    // The cold static still runs its initial recipe under a retained lease.
    let original = actor.call_struct_with_cancel(&saved, (), &cancel).unwrap();
    actor.set_with_cancel(&first, &field1, 41, &cancel).unwrap();
    assert_eq!(actor.call(check, ()).unwrap(), 105);
    let (second, field2) = publish(&mut actor, 2);
    assert_eq!(actor.call(check, ()).unwrap(), 106);

    // The second string can only fit after sweeping the first.
    let pressure = "x".repeat(3072);
    drop(actor.root_string_with_cancel(&pressure, &cancel).unwrap());
    drop(actor.root_string_with_cancel(&pressure, &cancel).unwrap());
    // The same generated body is still installed. Publishing it as a
    // current frame would stamp the new allocation with field2's epoch.
    actor.start_backend_observation();
    let built = actor.call_struct_with_cancel(&build, (), &cancel).unwrap();
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (2, 0));
    assert_eq!(actor.get_with_cancel(&built, &field0, &cancel).unwrap(), 7);
    assert!(matches!(
        actor.get_with_cancel(&built, &field2, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    let alias = actor.call_struct_with_cancel(&saved, (), &cancel).unwrap();
    assert!(matches!(
        actor.get_with_cancel(&alias, &field2, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    actor.set_with_cancel(&alias, &field0, 12, &cancel).unwrap();
    assert_eq!(
        actor.get_with_cancel(&original, &field0, &cancel).unwrap(),
        12
    );
    assert_eq!(actor.get_with_cancel(&first, &field1, &cancel).unwrap(), 41);
    assert!(matches!(
        actor.set_with_cancel(&second, &field1, 0, &cancel),
        Err(ReflectionAccessError::Generation)
    ));
    assert_eq!(actor.get_with_cancel(&second, &field2, &cancel).unwrap(), 9);

    // After adoption two five-word counters fit exactly. Their page
    // still has holes when the next charge has to fail.
    let mut tight = program.runtime(RuntimeLimits {
        max_heap_bytes: 96,
        ..RuntimeLimits::default()
    });
    let kept = tight.call_struct_with_cancel(&fresh, (), &cancel).unwrap();
    tight.set_with_cancel(&kept, &field2, 37, &cancel).unwrap();
    let held = tight.call_struct_with_cancel(&fresh, (), &cancel).unwrap();
    let Err(error) = tight.call_struct_with_cancel(&fresh, (), &cancel) else {
        panic!("a third live counter exceeds the quota")
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), constructor);
    drop(held);
    let replacement = tight.call_struct_with_cancel(&fresh, (), &cancel).unwrap();
    assert_eq!(tight.get_with_cancel(&kept, &field2, &cancel).unwrap(), 37);
    assert_eq!(
        tight
            .get_with_cancel(&replacement, &field2, &cancel)
            .unwrap(),
        9
    );
}

#[test]
fn unsupported_required_jit_entry_is_rejected_during_link() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, EFFECTFUL))
        .unwrap();
    let product = prepare(&checked, &Default::default()).unwrap();
    opcode_pc(&product, "main", Opcode::FormatBuiltin);
    let required = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
    let entry = function_ref(&product, "main");
    let engine = mixed_engine(core_engine(&cancel).unwrap(), &product, "main");

    // The same verified executable and JIT engine can run these effects when
    // interpreter fallback is allowed. Requiring the entry must fail at link.
    let program = engine.link(product, &cancel).unwrap();
    let calls = program.bind::<(), i32>("calls").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 0);
    let entries = actor.jit_entries();
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(1)
    );
    assert_eq!(actor.jit_entries(), entries, "main stays interpreted");
    assert_eq!(actor.call_with_cancel(calls, (), &cancel).unwrap(), 1);
    assert_eq!(
        actor.jit_entries(),
        entries + 1,
        "the warm getter enters JIT"
    );

    assert!(matches!(
        engine.require_jit_entry().link(required, &cancel),
        Err(LinkError::Jit(JitPreparationError::UnsupportedEntry(EntryRejection::Backend(id)))) if id == entry
    ));
}
