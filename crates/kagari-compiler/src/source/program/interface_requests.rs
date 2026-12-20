//! Route foreign table obligations, not synthetic method applications, to the owner.
use crate::source::{
    admission::CheckedCompilation,
    program::{SourceProgramError, update_requests::RequestQueue},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::exec_types::InterfaceTableApplication;
use kagari_mir::program::{ProgramError, ProgramErrorKind};
use kagari_types::ty::Ty;

pub(super) struct ForeignInterfaces<'a> {
    pub compilation: &'a CheckedCompilation<'a>,
    pub root: &'a ModuleIdentity,
    pub cancel: &'a CancellationToken,
}

impl ForeignInterfaces<'_> {
    pub fn request(
        &self,
        caller: &ModuleIdentity,
        instance: &InterfaceTableApplication,
        requests: &mut RequestQueue,
    ) -> Result<(), SourceProgramError> {
        let root = self.root;
        let Some(implementation) = instance.key.authored() else {
            return Ok(());
        };
        let arguments = &instance.arguments;
        if arguments.is_empty() || implementation.module() == caller {
            return Ok(());
        }
        self.cancel.check().map_err(|_| ProgramError {
            module: Box::new(root.clone()),
            kind: ProgramErrorKind::Cancelled,
        })?;
        if !arguments.iter().all(Ty::is_concrete)
            || self
                .compilation
                .module_index(implementation.module())
                .is_none()
        {
            return Err(ProgramError {
                module: Box::new(root.clone()),
                kind: ProgramErrorKind::InterfaceContract(implementation.clone()),
            }
            .into());
        }
        requests
            .construction(instance.clone())
            .map_err(|error| SourceProgramError::Lowering {
                module: Box::new(root.clone()),
                error,
            })?;
        Ok(())
    }
}
