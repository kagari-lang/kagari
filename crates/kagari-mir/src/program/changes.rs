//! Source patch inputs have local instruction operands but symbolic links.
//! Only the Compact patch verifier can resolve those against an installation.

use crate::{
    passes::{PassOptions, optimize_with},
    program::{
        MirChanges, ProgramError, ProgramErrorKind, ProgramFunctionRef, records::MirProgram,
        updates::planning::PlannedModule,
    },
    verify::verify_local,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::updates::UpdateEvidence;
use std::collections::{HashMap, HashSet};

impl MirChanges {
    /// Check the changed bodies before optimization and rebuild their analyses
    /// afterwards. Cells without supplied initializer code are imports, even
    /// when their declaring module is the one being patched.
    pub fn compile(
        input: MirProgram<UpdateEvidence, PlannedModule>,
        options: &PassOptions,
        cancel: &CancellationToken,
    ) -> Result<Self, ProgramError> {
        let supplied: HashSet<_> = input
            .update_evidence
            .initializers
            .iter()
            .map(|cell| &cell.declaration)
            .collect();
        let mut modules = Vec::new();
        let mut bindings = HashMap::new();
        for (index, plan) in input.modules.into_iter().enumerate() {
            let module = plan.into_module();
            let identity = module.identity.clone();
            let error = |kind| ProgramError {
                module: Box::new(identity.clone()),
                kind,
            };
            let verify = |module, cancel: &CancellationToken| {
                verify_local(module, cancel, Some(&supplied)).map(|checked| checked.seal())
            };
            let module = verify(module, cancel)
                .and_then(|module| optimize_with(module, input.overflow, options, cancel, verify))
                .map_err(|cause| error(ProgramErrorKind::Verification(cause)))?
                .module;
            for body in &module.functions {
                cancel
                    .check()
                    .map_err(|_| error(ProgramErrorKind::Cancelled))?;
                let target = ProgramFunctionRef {
                    module: index,
                    function: body.id,
                };
                if bindings.insert(body.instance.clone(), target).is_some() {
                    return Err(error(ProgramErrorKind::InvalidGraph));
                }
            }
            modules.push(module);
        }
        Ok(Self {
            modules,
            bindings,
            root: input.root,
            exports: input.exports,
            overflow: input.overflow,
            update_evidence: input.update_evidence,
            interface_views: input.interface_views,
        })
    }
}
