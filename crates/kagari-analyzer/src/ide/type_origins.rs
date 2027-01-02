//! Physical providers of types in checked editor operations.

use crate::file::FileQueries;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{definition::DefinitionId, references::DefinitionReferences},
    span::Span,
};
use kagari_sema::{
    db::ProjectView,
    declarations::DeclarationId,
    typeck::table::{ResolvedTypeRef, ResolvedTypeTarget},
};
use kagari_source::identity::FileSpan;
use std::collections::BTreeSet;

pub(super) type TypeOrigins<T> = Vec<(DefinitionId, Option<T>)>;

pub(super) struct TypeTargets<'a> {
    ids: BTreeSet<DefinitionId>,
    cancel: &'a CancellationToken,
}

impl<'a> TypeTargets<'a> {
    pub(super) fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            ids: BTreeSet::new(),
            cancel,
        }
    }

    pub(super) fn record(&mut self, ty: &impl DefinitionReferences) -> Option<()> {
        ty.visit_definition_ids(
            &mut |id| {
                self.ids.insert(id.clone());
                Ok(())
            },
            self.cancel,
        )
        .ok()
    }

    // Normalization can erase the written declaration, e.g. `type Count = i32`.
    pub(super) fn reference(&mut self, reference: &ResolvedTypeRef) -> Option<()> {
        if let Some(ResolvedTypeTarget::Source(id) | ResolvedTypeTarget::AssociatedType(id)) =
            &reference.target
        {
            self.ids.insert(id.clone());
        }
        self.record(&reference.ty)
    }

    pub(super) fn within(&mut self, file: &FileQueries<'_>, site: Span) -> Option<()> {
        let facts = file.facts();
        let nodes = &facts.lowered.module.nodes;
        for (id, span) in nodes.body_type_ref_sites(file.body_owner()?) {
            self.cancel.check().ok()?;
            if site.start <= span.start && span.end <= site.end {
                self.reference(facts.typed.type_table().type_ref(id)?)?;
            }
        }
        Some(())
    }

    pub(super) fn origins<T>(
        self,
        view: &ProjectView,
        wrap: impl Fn(FileSpan) -> T,
    ) -> Option<TypeOrigins<T>> {
        self.ids
            .into_iter()
            .map(|id| {
                self.cancel.check().ok()?;
                let origin = view
                    .declaration(&DeclarationId::Definition(id.clone()))
                    .map(|d| wrap(d.origin));
                Some((id, origin))
            })
            .collect()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use crate::query_tests::{fixture_module, project_packages, set_fixture};
    use kagari_sema::db::{ProjectView, SemanticDb};
    use kagari_source::{identity::FileId, source_database::SourceDatabase};

    pub(in crate::ide) const APP: &str =
        include_str!("../../tests/fixtures/lsp/local-agreement.kgr");

    pub(in crate::ide) fn owners(text: &str) -> (FileId, [ProjectView; 3]) {
        let mut sources = SourceDatabase::default();
        let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
        let cancel = Default::default();
        let owner = |path| {
            let mut backend = SourceDatabase::default();
            set_fixture(
                &mut backend,
                path,
                fixture_module("provider", &[]),
                include_str!("../../tests/fixtures/lsp/agreement-provider.kgr"),
            );
            let snapshot = sources
                .snapshot()
                .include_files(backend.snapshot().files().cloned(), &cancel)
                .unwrap();
            project_packages(snapshot, &[("app", "dep", "provider")])
        };
        let first = owner("first");
        let views = [first.clone(), first, owner("second")]
            .map(|snapshot| SemanticDb::default().snapshot(snapshot, &cancel).unwrap());
        (file, views)
    }
}
