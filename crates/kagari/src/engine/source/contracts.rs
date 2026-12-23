//! Bind compile-only providers atomically, after checking their full declarations.

use super::{SourceSession, inputs::source_error};
use crate::{CompileResult, module::HostContract};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_hir::host_declarations::Evidence;
use std::{collections::BTreeMap, num::NonZeroUsize};

impl SourceSession {
    /// Capture the editor-visible part of installed and imported Host contracts.
    ///
    /// Supply the result to the analyzer's `EditorWorkspace::set_host_declarations`
    /// when declarations were published separately from this session. Only
    /// generated providers contribute records. They grant no imports or runtime
    /// bindings. Returns an error on cancellation.
    pub fn host_declarations(
        &self,
        cancel: &CancellationToken,
    ) -> CompileResult<BTreeMap<ModuleIdentity, Evidence>> {
        self.source_providers.host_declarations(cancel)
    }

    /// Add a callback-free Host contract to the explicit script root.
    ///
    /// A single package may be renamed. For a contract with multiple packages,
    /// name the imported package directly. Its other packages remain private
    /// to the provider graph. Script dependencies receive no implicit binding.
    /// Invalid aliases, duplicate providers, unavailable adapters, mismatched
    /// declarations and cancellation leave this session unchanged.
    pub fn bind_host_contract(
        &mut self,
        alias: &str,
        contract: HostContract,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        let providers = self.source_providers.bind(alias, &contract, cancel)?;
        // Check every imported package, even if the eventual script never
        // uses it or only requests diagnostics. The verifier sees the same
        // Core, Std and adapter selection as the prospective session.
        let verifier = Self::new(Some("/"), providers.clone())?;
        let source = verifier.prepare_snapshot(verifier.source_snapshot(), [], cancel)?;
        for package in contract.packages() {
            let root = ModuleIdentity::root(package.clone());
            let file = source
                .module(&root)
                .ok_or_else(|| source_error(format!("missing Host contract root {root}")))?;
            let checked = verifier.compile_snapshot(source.clone(), file.id(), cancel)?;
            checked.compilation_input(NonZeroUsize::MIN, cancel)?;
        }
        self.source_providers = providers;
        Ok(())
    }
}
