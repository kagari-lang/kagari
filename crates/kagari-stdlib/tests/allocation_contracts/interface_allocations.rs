//! Repeated dispatch must not copy metadata for unused interface methods.
use super::native_allocations_counter::{measured, verify_counter};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram, word::Opcode};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{CompactProviders, RuntimeLimits};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

use std::hint::black_box;

fn repeated_dispatch_cost(source: String, expected: i32) -> (usize, usize) {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("interface-width.kgr", source, SourceLayer::Base)
        .unwrap();
    let source = include_foundation(sources.snapshot(), &cancel).unwrap();
    let snapshot = SemanticDb::default().snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let code = compact_emit::emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(code, &cancel).unwrap();
    let bytes = CompactArtifact::from_verified(verified, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (verified, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let entry = verified.program().exports.entry.as_ref().unwrap();
    let body = verified
        .program()
        .functions
        .iter()
        .position(|body| body.identity.named_declaration() == Some(entry))
        .unwrap();
    assert!(
        verified
            .instructions(FunctionRef::new(body))
            .unwrap()
            .iter()
            .any(|word| word.opcode == Opcode::CallInterface)
    );
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16 * 1024,
        ..RuntimeLimits::default()
    });
    let mut run = || {
        let actual = actor.run_entry(&cancel).unwrap().scalar::<i32>();
        assert_eq!(black_box(actual), Some(expected));
    };
    for _ in 0..5 {
        run();
    }
    let (counts, _) = measured(&mut run);
    // Cleanup is verified with repeated runs on the same bounded actor.
    for _ in 0..1000 {
        run();
    }
    (counts.allocations, counts.requested_bytes)
}

fn width_source(width: usize, inherited: bool) -> String {
    let (header, impls, interface, invocation) = if inherited {
        (
            "trait Parent<T> { fn identity(self, value: T) -> T { value } } trait Child: Parent<i32> {",
            "struct Worker {} impl Parent<i32> for Worker {} impl Child for Worker {",
            "Child",
            "worker.identity(42)",
        )
    } else {
        (
            "trait Bench {",
            "struct Worker {} impl Bench for Worker {",
            "Bench",
            "worker.m0()",
        )
    };
    let mut source = String::from("use core::cmp::PartialOrd;");
    source.push_str(header);
    for index in 0..width {
        source.push_str(&format!("fn m{index}(self) -> i32;"));
    }
    source.push('}');
    source.push_str(impls);
    for index in 0..width {
        source.push_str(&format!("fn m{index}(self) -> i32 {{ 1 }}"));
    }
    source.push_str(&format!(
        "}} fn main() -> i32 {{ val worker: {interface} = Worker {{}}; var result = 0i32;          var iteration = 0; while iteration < 1000 {{ result += {invocation}; iteration += 1; }} result }}"
    ));
    source
}

#[test]
fn unused_interface_methods_do_not_increase_repeated_dispatch_allocations() {
    verify_counter();
    let baseline = repeated_dispatch_cost(width_source(1, false), 1000);
    for width in [8, 32] {
        assert_eq!(
            repeated_dispatch_cost(width_source(width, false), 1000),
            baseline
        );
    }
}

#[test]
fn inherited_closed_dispatch_cost_does_not_scale_with_unused_methods() {
    verify_counter();
    let baseline = repeated_dispatch_cost(width_source(1, true), 42000);
    for width in [8, 32] {
        assert_eq!(
            repeated_dispatch_cost(width_source(width, true), 42000),
            baseline
        );
    }
}
