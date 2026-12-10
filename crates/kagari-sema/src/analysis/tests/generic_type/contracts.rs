//! Ordinary application declarations used to exercise inference and recovery.
//! These bodies are test inputs, not a second implementation of library algorithms.

use crate::{AnalysisResult, AnalyzedModule, tests::analyze_with_standard};
use kagari_source::source::SourceFile;

const CONTRACTS: &str = include_str!("../../../../tests/fixtures/analysis/inference_contracts.kgr");

pub(super) fn analyze_contracts(source: &SourceFile) -> AnalysisResult<AnalyzedModule> {
    analyze_with_standard(&SourceFile::new(
        source.name(),
        format!("{CONTRACTS}\n{}", source.text()),
    ))
    .expect("installed declaration analysis")
}
