//! Cursor adapters preserving signature-before-body and selected-body-only routes.

use crate::{
    declarations::DeclarationQueries,
    file::{member_receiver_type_in, type_annotations_at, type_at_in, type_reference_at},
    sites::SourceSites,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::item::{Item, function::FunctionImplementation};
use kagari_sema::{
    analysis::{body::FunctionAnalysis, signatures::FileSignatures},
    declarations::Declaration,
};
use kagari_types::ty::Ty;

/// Queries borrowing checked signatures, never forcing body analysis.
#[derive(Debug, Clone, Copy)]
pub struct SignatureQueries<'a> {
    analysis: &'a FileSignatures,
}

impl<'a> SignatureQueries<'a> {
    /// Borrows a signature-stage result and its matching lowering.
    pub fn new(analysis: &'a FileSignatures) -> Self {
        Self { analysis }
    }

    /// Checked signature names and declaration sites only.
    pub fn definition_at(&self, offset: usize) -> Option<&'a Declaration> {
        DeclarationQueries::new(self.analysis.lowered(), self.analysis.declarations())
            .site_at(offset)
            .or_else(|| {
                let sites = SourceSites::build(
                    self.analysis.lowered(),
                    &self.analysis.syntax(),
                    &CancellationToken::default(),
                )
                .expect("uncancelled source sites");
                type_reference_at(
                    self.analysis.lowered(),
                    &sites,
                    self.analysis.signatures().facts().signature_facts(),
                    self.analysis.declarations(),
                    offset,
                )
                .flatten()
            })
    }

    /// Body annotations have no facts until a selected/full body query checks them.
    pub fn type_at(&self, offset: usize) -> Option<Ty> {
        type_annotations_at(
            self.analysis.lowered(),
            self.analysis.signatures().facts().signature_facts(),
            offset,
        )
        .min_by_key(|(len, _)| *len)
        .map(|(_, ty)| ty)
    }
}

/// Queries borrowing only one checked function and its prerequisite facts.
#[derive(Debug, Clone, Copy)]
pub struct FunctionQueries<'a> {
    analysis: &'a FunctionAnalysis,
}

impl<'a> FunctionQueries<'a> {
    /// Borrows a selected-body result without checking neighboring functions.
    pub fn new(analysis: &'a FunctionAnalysis) -> Self {
        Self { analysis }
    }

    fn contains(&self, offset: usize) -> bool {
        let lowered = self.analysis.lowered();
        let function = &lowered.module.headers.functions[self.analysis.function().index()];
        assert_eq!(
            function.id,
            self.analysis.function(),
            "selected function owner mismatch"
        );
        function.implementation == FunctionImplementation::Script && {
            let span = lowered.module.item_site(Item::Function(function.id)).full;
            span.start <= offset && offset <= span.end
        }
    }

    /// Returns checked types only inside the selected function's lexical extent.
    pub fn type_at(&self, offset: usize) -> Option<Ty> {
        self.contains(offset)
            .then(|| type_at_in(self.analysis.lowered(), self.analysis.type_table(), offset))
            .flatten()
    }

    /// Returns a checked receiver only inside the selected function.
    pub fn member_receiver_type(&self, offset: usize) -> Option<Ty> {
        self.contains(offset)
            .then(|| {
                member_receiver_type_in(self.analysis.lowered(), self.analysis.type_table(), offset)
            })
            .flatten()
    }
}
