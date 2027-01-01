//! Project acquisition shared by hosts and command-line tooling.

use crate::{
    error::PackageError,
    graph::{GraphLimits, ResolvedGraph},
    host::HostSourcePackage,
    input::InputTree,
    lock::{Lockfile, ResolutionOptions},
    modules::ModuleLimits,
    path,
    snapshot::{ProgramCapture, ProgramInputs},
    workspace::{MemberSelection, WorkspaceInputs},
};
use kagari_base::cancellation::CancellationToken;
use std::{collections::BTreeMap, sync::Arc};

/// Acquisition and selection policy for one project request.
#[derive(Debug, Clone, Default)]
pub struct ProjectOptions {
    pub selection: MemberSelection,
    /// Enable test-only items in each selected root. Dependencies always
    /// retain their ordinary selection, even if also selected as roots.
    pub test: bool,
    /// Explicit immutable providers; dependency keys never initiate remote lookup.
    pub hosts: BTreeMap<String, Arc<HostSourcePackage>>,
    pub resolution: ResolutionOptions,
    pub graph_limits: GraphLimits,
    /// Source acquisition limits apply to each physical document.
    pub module_limits: ModuleLimits,
}

/// One resolved workspace and isolated immutable inputs for its selected roots.
///
/// The lock covers all members, including ones whose bodies were not captured.
/// Compilation and execution remain separate from acquisition. Retaining this
/// snapshot keeps the previous sources even after the provider changes.
#[derive(Debug, Clone)]
pub struct ProjectInputs {
    workspace: WorkspaceInputs,
    graph: ResolvedGraph,
    lock: Lockfile,
    programs: BTreeMap<String, ProgramInputs>,
}

/// Resolved project with independent root capture outcomes and an unpublished lock.
#[derive(Debug, Clone)]
pub struct ProjectDiscovery {
    pub workspace: WorkspaceInputs,
    pub graph: ResolvedGraph,
    pub lock: Lockfile,
    pub roots: BTreeMap<String, ProgramCapture>,
    /// Additional Test captures for a dual-mode check, keyed like the Normal roots.
    pub test_roots: BTreeMap<String, ProgramCapture>,
}

impl ProjectDiscovery {
    pub fn is_complete(&self) -> bool {
        self.roots
            .values()
            .chain(self.test_roots.values())
            .all(|root| root.program.is_some())
    }

    /// Resolves once, retaining each selected root's independent capture result.
    /// Request-wide manifest/resolution errors and cancellation remain fatal.
    /// Callers must not publish the lock when any root is incomplete.
    pub fn load(
        input: &impl InputTree,
        directory: &str,
        options: &ProjectOptions,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        Self::discover(input, directory, options, false, cancel)
    }

    /// Resolve once and capture both variants regardless of the single-root
    /// test switch. Each variant retains its own diagnostics. Both contribute
    /// to completeness for lock publication.
    pub fn load_with_tests(
        input: &impl InputTree,
        directory: &str,
        options: &ProjectOptions,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        Self::discover(input, directory, options, true, cancel)
    }

    fn discover(
        input: &impl InputTree,
        directory: &str,
        options: &ProjectOptions,
        both: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        let workspace = WorkspaceInputs::load(
            input,
            directory,
            options.graph_limits.workspace,
            Default::default(),
            cancel,
        )?;
        let selected = workspace.select(&options.selection)?;
        let previous = Lockfile::load(input, &workspace.directory, cancel)?;
        let graph = ResolvedGraph::resolve(
            input,
            &workspace,
            &options.hosts,
            previous.as_ref(),
            options.resolution,
            options.graph_limits,
            cancel,
        )?;
        let mut test_roots = BTreeMap::new();
        let roots = graph.capture_selected(
            input,
            selected
                .into_iter()
                .map(|(directory, _)| path::relative(&workspace.directory, directory)),
            options,
            both.then_some(&mut test_roots),
            cancel,
        )?;
        cancel.check()?;
        Ok(Self {
            lock: Lockfile::from_graph(&graph),
            workspace,
            graph,
            roots,
            test_roots,
        })
    }
}

impl ProjectInputs {
    /// Resolves a project and captures each selected root without writing files.
    ///
    /// `directory` names the invoking manifest directory relative to the approved
    /// input root. Discovery/inheritance, selection and locking use their existing
    /// owners. Filesystem and virtual inputs therefore follow exactly the same
    /// policy. The existing lock is read from the discovered workspace root.
    /// Publish `lockfile()` separately through `Lockfile::publish` when desired.
    ///
    /// Returns manifest/selection/lock/capture errors or cancellation. No partial
    /// project is returned. Mutable filesystem providers retain their documented
    /// host-controlled mutation assumption; this is not an OS snapshot operation.
    pub fn load(
        input: &impl InputTree,
        directory: &str,
        options: &ProjectOptions,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        let discovery = ProjectDiscovery::load(input, directory, options, cancel)?;
        let programs = discovery
            .roots
            .into_iter()
            .map(|(member, capture)| capture.into_complete().map(|program| (member, program)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            workspace: discovery.workspace,
            graph: discovery.graph,
            lock: discovery.lock,
            programs,
        })
    }

    pub fn workspace(&self) -> &WorkspaceInputs {
        &self.workspace
    }

    pub fn graph(&self) -> &ResolvedGraph {
        &self.graph
    }

    pub fn lockfile(&self) -> &Lockfile {
        &self.lock
    }

    /// Selected roots keyed by portable member directory relative to the workspace.
    /// Each value contains only that root's dependency closure, not sibling members.
    pub fn programs(&self) -> &BTreeMap<String, ProgramInputs> {
        &self.programs
    }
}
