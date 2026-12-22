//! External pair verification in one immutable consumer view.
//! Each root still selects its own program, exports and diagnostics.

use super::{Projection, UnitError, render};
use crate::source::admission::{AdmissionError, CheckedModule, source_host};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_hir::collections::HashSet;
use kagari_sema::{
    compile_input::program::CheckedSourceModule,
    db::ProjectView,
    program::{CheckedProgram, ProgramCheckError},
};
use kagari_source::identity::FileId;

/// Completed members belong to exactly this snapshot and provider set.
/// A new receiving view starts empty, including after any source edit.
pub struct Receiver<'a> {
    view: &'a ProjectView,
    providers: &'a [ExecutableModule],
    admitted: HashSet<ModuleIdentity>,
    schemas: HashSet<DefinitionId>,
}

/// One checked root, retained only through physical coverage and projection.
pub struct Library<'a, 'view> {
    receiver: &'a mut Receiver<'view>,
    program: CheckedProgram,
}

impl<'view> Receiver<'view> {
    /// Use the installation's immutable, identity-sorted provider records.
    pub fn new(view: &'view ProjectView, providers: &'view [ExecutableModule]) -> Self {
        Self {
            view,
            providers,
            admitted: HashSet::default(),
            schemas: HashSet::default(),
        }
    }

    /// Report the first failing supplier in caller order, before projecting its pair.
    pub fn check(
        &mut self,
        root: FileId,
        cancel: &CancellationToken,
    ) -> Result<Library<'_, 'view>, ProgramCheckError> {
        let program = self.view.check_program(root, cancel)?;
        Ok(Library {
            receiver: self,
            program,
        })
    }
}

impl Library<'_, '_> {
    /// Only the selected owner contributes output. Re-admit its members if
    /// they were previously only dependencies, without retaining other roots.
    pub fn project(self, cancel: &CancellationToken) -> Result<Projection, UnitError> {
        let _stage = observe::span("pairs.project");
        let Self { receiver, program } = self;
        let root = program.root().lowered.source.module_identity();
        let owner = root.package();
        if root != &ModuleIdentity::root(owner.clone()) {
            return Err(UnitError::MissingPackage);
        }
        let sources = CheckedSourceModule::for_members(
            &program,
            |module| {
                let id = module.lowered.source.module_identity();
                id.package() == owner || !receiver.admitted.contains(id)
            },
            cancel,
        )
        .map_err(AdmissionError::from)?;
        let mut members = Vec::with_capacity(sources.len());
        for source in sources {
            cancel.check().map_err(|_| UnitError::Cancelled)?;
            let id = source.source().module_identity();
            let provider = receiver
                .providers
                .binary_search_by(|record| record.identity.cmp(id))
                .ok()
                .map(|index| &receiver.providers[index]);
            members.push(CheckedModule::admit(source, &program, provider, cancel)?);
        }
        // Provider records were checked against the declaring module's
        // visibility. A schema also needs an admitted owner in this closure.
        source_host::validate_schema_closure(
            &members,
            |id| receiver.schemas.contains(id) && program.dependencies(id.module()).is_some(),
            cancel,
        )?;
        let mut selected = Vec::new();
        for member in &members {
            cancel.check().map_err(|_| UnitError::Cancelled)?;
            let id = member.source().module_identity();
            receiver.admitted.insert(id.clone());
            for schema in member.registered_host_schemas() {
                cancel.check().map_err(|_| UnitError::Cancelled)?;
                receiver.schemas.insert(schema.declaration.clone());
            }
            if id.package() == owner {
                selected.push(member);
            }
        }
        render(selected, |id| program.dependencies(id), cancel)
    }
}
