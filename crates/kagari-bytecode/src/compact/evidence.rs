//! Producer projection and independent reconciliation of compact update evidence.

mod canonical;
mod inventory;

#[cfg(test)]
mod tests;

use self::inventory::Index;
use crate::compact::{
    catalog::{check, graph::Graph, require},
    program::CompactProgram,
    verify::{ClosureEntry, VerifyError, closures},
    word::{DecodedInstruction, MAX_FUNCTION_WORDS, decode_at},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    decode_limits::MAX_INSTRUCTIONS,
    exec_types::proofs::ProofCatalog,
    updates::{
        UpdateEvidence, admission,
        limits::{Budget, Limits, UpdateError},
    },
};
use std::mem;

/// Refresh current targets and actual compact body records after emission.
///
/// The caller supplies pre-optimization evidence for the same bodies and source
/// inventory. This preserves its vocabulary, instructions and call obligations;
/// it does not authenticate them or grant executable verification authority.
/// Malformed words, mismatched inventory and bounded-work exhaustion fail without
/// modifying `program`.
pub fn project_evidence(
    program: &mut CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let graph = Graph::new(program, cancel)?;
    let mut budget = Budget::new(Limits::default(), cancel).map_err(update_error)?;
    let inventory = Index::new(&graph, &mut budget, cancel)?;
    let mut words_left = MAX_INSTRUCTIONS;
    let mut decoded = Vec::with_capacity(program.functions.len());
    for function in &program.functions {
        check(cancel)?;
        let words = &function.words;
        if words.len() > MAX_FUNCTION_WORDS {
            return Err(VerifyError::Limit("compact function words"));
        }
        words_left = words_left
            .checked_sub(words.len())
            .ok_or(VerifyError::Limit("total compact words"))?;
        let mut pc = 0;
        let mut instructions = Vec::new();
        while pc < words.len() {
            budget.visit().map_err(update_error)?;
            let instruction = decode_at(words, pc).map_err(|_| {
                VerifyError::InvalidProduct("compact evidence instruction encoding")
            })?;
            pc = instruction.next_pc;
            instructions.push(instruction);
        }
        decoded.push(instructions);
    }
    // Preserve the producer's source and pre-optimization records. Targets use
    // compact global placement, regardless of the producer's numbering.
    let evidence = &program.update_evidence;
    let entries = closures::collect(program, cancel)?;
    let declared = inventory.declared(evidence, &mut budget)?;
    let bodies = inventory.actual(&graph, &decoded, &entries, &declared, &mut budget, cancel)?;
    inventory.validate_owners(&graph, evidence, &mut budget)?;
    let mut projected = UpdateEvidence {
        targets: inventory.targets.clone(),
        source_manifest: evidence.source_manifest.clone(),
        sources: evidence.sources.clone(),
        bodies: Vec::new(),
        initializers: evidence.initializers.clone(),
        selections: evidence.selections.clone(),
    };
    for actual in bodies {
        budget.visit().map_err(update_error)?;
        let previous =
            declared
                .get(&actual.requirement.origin)
                .ok_or(VerifyError::InvalidProduct(
                    "missing preserved compact body",
                ))?;
        require(
            previous.classification == actual.classification
                && previous.signature == actual.signature
                && previous.captures == actual.captures,
            "preserved compact body contract",
        )?;
        let mut body = actual;
        let actual_calls = mem::take(&mut body.requirement.calls);
        body.format = previous.format;
        body.instructions.clone_from(&previous.instructions);
        body.requirement
            .calls
            .clone_from(&previous.requirement.calls);
        for call in actual_calls {
            let mut found = false;
            for previous in &body.requirement.calls {
                budget.visit().map_err(update_error)?;
                if previous == &call {
                    found = true;
                    break;
                }
            }
            if !found {
                budget.records(1).map_err(update_error)?;
                body.requirement.calls.push(call);
            }
        }
        projected.bodies.push(body);
    }
    admission::validate_inventory(&projected, &inventory.borrowed(), &mut budget)
        .map_err(update_error)?;
    program.update_evidence = projected;
    Ok(())
}

pub(super) fn verify_evidence(
    graph: &Graph<'_>,
    catalog: &ProofCatalog<'_>,
    decoded: &[Vec<DecodedInstruction>],
    entries: &[Option<ClosureEntry>],
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let program = graph.program;
    let evidence = &program.update_evidence;
    let mut budget = Budget::new(Limits::default(), cancel).map_err(update_error)?;
    let inventory = Index::new(graph, &mut budget, cancel)?;
    admission::validate_inventory(evidence, &inventory.borrowed(), &mut budget)
        .map_err(update_error)?;
    inventory.validate_owners(graph, evidence, &mut budget)?;
    verify_source_manifest(program, cancel)?;
    let declared = inventory.declared(evidence, &mut budget)?;
    let actual = inventory.actual(graph, decoded, entries, &declared, &mut budget, cancel)?;
    inventory::validate_references(
        &inventory,
        graph,
        evidence,
        &actual,
        catalog,
        &mut budget,
        cancel,
    )?;
    for actual in actual {
        let previous = declared
            .get(&actual.requirement.origin)
            .ok_or(VerifyError::InvalidProduct("missing compact body evidence"))?;
        admission::validate_executable_edges(previous, &actual, &mut budget)
            .map_err(update_error)?;
    }
    admission::validate_semantics(
        evidence,
        &inventory.direct,
        program.modules.iter().flat_map(|module| {
            module
                .native_imports
                .iter()
                .map(|import| (&module.identity, import))
        }),
        catalog,
        &mut budget,
    )
    .map_err(update_error)
}

fn verify_source_manifest(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    const MISMATCH: &str = "executable source manifest differs from update evidence";
    match (
        &program.source_manifest,
        &program.update_evidence.source_manifest,
    ) {
        (None, None) => Ok(()),
        (Some(executable), Some(evidence)) => {
            require(
                executable.documents.len() == evidence.documents.len()
                    && executable.declarations.len() == evidence.declarations.len(),
                MISMATCH,
            )?;
            for (left, right) in executable.documents.iter().zip(&evidence.documents) {
                check(cancel)?;
                require(left == right, MISMATCH)?;
            }
            for (left, right) in executable.declarations.iter().zip(&evidence.declarations) {
                check(cancel)?;
                require(left == right, MISMATCH)?;
            }
            Ok(())
        }
        _ => Err(VerifyError::InvalidProduct(MISMATCH)),
    }
}

fn update_error(error: UpdateError) -> VerifyError {
    match error {
        UpdateError::Cancelled => VerifyError::Cancelled,
        UpdateError::LimitExceeded => VerifyError::Limit("compact update evidence"),
        _ => VerifyError::InvalidProduct("compact update evidence"),
    }
}
