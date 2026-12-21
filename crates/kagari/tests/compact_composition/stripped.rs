//! Visible behavior must survive delivery without source or producer-only facts.

use kagari::engine::source::{ArtifactOptions, CheckedModule, SourceSession, export};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::engine::with_jit;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    patch::{Authority, Patch},
    program::{ModuleRef, contract::Row},
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Operands},
};
use kagari_compiler::{
    bytecode::compact_emit::emit_patch,
    source::{admission::CheckedCompilation, program::lower_changes},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::{Engine, SharedProgram};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

pub(super) fn build(session: &SourceSession, uri: &str, source: &str) -> CompactArtifact {
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap();
    export(&checked, Default::default()).unwrap()
}

pub(super) fn load(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}

pub(super) fn engines(engine: impl Fn() -> Engine) -> impl IntoIterator<Item = (Engine, bool)> {
    [
        (engine(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (with_jit(engine()).unwrap(), true),
    ]
}

// Rebuild the stripped package directly from the edited instructions.
pub(super) fn change_instruction(
    original: &VerifiedCompactProgram,
    index: usize,
    op: &DecodedInstruction,
    operands: Operands,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut draft = original.program().clone();
    rewrite(&mut draft.functions[index], cancel, |item| {
        vec![(
            item.opcode,
            if item.start_pc == op.start_pc {
                operands
            } else {
                item.operands
            },
        )]
    })
    .unwrap();
    let candidate = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(candidate, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

// A new specialization of a fixed library or a new table for an existing
// receiver needs the checked compiler selection, even on a stripped base.
struct Approved<'a>(&'a CheckedCompilation<'a>, &'a [Vec<ModuleRef>]);

impl Authority for Approved<'_> {
    fn writable(&self, owner: &ModuleIdentity) -> bool {
        self.0.module(owner).is_some()
    }

    fn dependencies(&self) -> &[Vec<ModuleRef>] {
        self.1
    }

    fn relationship(&self, patch: &Patch, row: Row) -> bool {
        self.writable(&patch.modules[row.owner.index()].module.identity)
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

pub(super) fn standard_editor<'a>(
    first: &CheckedModule,
    cancel: &'a CancellationToken,
) -> impl FnMut(&SharedProgram, &str) + 'a {
    let session = SourceSession::standard(None, cancel).unwrap();
    let uri = first.source_name.clone();
    let mut previous = first.program().clone();
    let modules = portable::evidence(cancel).unwrap();
    let evidence: Vec<_> = modules
        .iter()
        .filter(|m| previous.dependencies(&m.identity).is_some())
        .map(|m| (&m.identity, m))
        .collect();
    let mut baseline =
        CheckedCompilation::from_program_with_provider_evidence(&previous, &evidence, cancel)
            .unwrap()
            .baseline(cancel)
            .unwrap();
    let options = ArtifactOptions::default().lowering;
    move |program, text| {
        let base = program.patch_base();
        let directory = base.directory().unwrap();
        let input = session
            .analyze_source(SourceFile::new(&uri, text), cancel)
            .unwrap();
        let (checked, changes) = input
            .snapshot()
            .check_update(input.root(), &previous, cancel)
            .unwrap();
        let compilation =
            CheckedCompilation::for_changes(&checked, &baseline, &changes, cancel).unwrap();
        let mir = lower_changes(&compilation, &options, directory, &changes).unwrap();
        let emitted = emit_patch(&mir, directory, options.optimization.level, cancel).unwrap();
        let next = compilation.baseline(cancel).unwrap();
        let update = base
            .prepare(
                emitted.patch,
                &Approved(&compilation, &emitted.dependencies),
                cancel,
            )
            .unwrap();
        program.publish(update).unwrap();
        previous = checked;
        baseline = next;
    }
}
