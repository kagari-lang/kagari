//! Bounded session storage for semantic products without source units or lowering IDs.

use super::{SemanticCacheLimits, persistence::BodySession, recency::Recency};
use crate::{
    analysis::inputs::AnalysisInputs,
    db::{declarations::ModuleEntry, edits::Rows, signatures::PureSignatures},
    program::CheckedProgram,
    typeck::{const_budget::ConstLimits, constant_facts::PureConstants, table::BodyCheckResult},
};
use blake3::Hasher as Blake3;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_hir::{collections::PersistentMap, imports::ModuleGraph};
#[cfg(test)]
use kagari_source::identity::FileId;
use kagari_source::package::PackageEnvironment;
use kagari_syntax::parser::ParseLimits;
use std::{
    iter,
    sync::{Arc, Mutex},
};

pub(crate) type Fingerprint = [u8; 32];

#[cfg(test)]
mod tests;

/// A workspace digest deliberately excludes const limits (a separate Tier 2b input)
/// and all source-unit identities. The declaration/catalog work still runs per view.
pub(super) fn workspace_key(
    modules: &Rows<ModuleEntry>,
    graph: &ModuleGraph,
    packages: &PackageEnvironment,
    inputs: &AnalysisInputs,
    installed: Option<&CheckedProgram>,
    cancel: &CancellationToken,
) -> Result<Option<Fingerprint>, Cancelled> {
    let _stage = observe::span("sema.workspace_key");
    let mut hash = SemanticHash::new("kagari sema workspace v1");
    let ParseLimits {
        max_diagnostics,
        max_nesting,
        max_tree_depth,
    } = inputs.parse_limits();
    hash.packages(packages);
    hash.number(inputs.max_semantic_diagnostics());
    hash.number(max_diagnostics);
    hash.number(max_nesting);
    hash.number(max_tree_depth);
    hash.number(modules.len());
    // Source IDs and allocation order change across captures. Only unique
    // module owners provide a portable ordering for declaration evidence.
    if graph.modules().len() != modules.len() {
        return Ok(None);
    }
    for (_, node) in graph.modules() {
        cancel.check()?;
        let file = &modules[&node.file];
        // Header recovery and duplicate declarations retain their own lookup/order
        // rules. Executable recovery may reuse signatures only against an equal
        // header inventory and participation graph.
        if file.has_header_errors {
            return Ok(None);
        }
        hash.module(file.source().module_identity());
        // In the update-only comparison, substitute the installed header
        // only after proving the edit cannot change another module's type
        // inputs. All current package, configuration, impl occurrence and
        // participation fields below must still match the installed key.
        // Never publish the substituted key to any cache.
        if let Some(old) =
            installed.and_then(|program| program.member(file.source().module_identity()))
            && !Arc::ptr_eq(&old.lowered, &file.header.lowered)
        {
            if !old
                .lowered
                .module
                .same_type_headers(&file.header.lowered.module)
            {
                return Ok(None);
            }
            hash.digest(&old.lowered.module.items_fingerprint());
        } else {
            hash.digest(&file.items_digest);
        }
        // The header digest fixes written headers and canonical requests.
        // Equal text can still have a different installed occurrence for either origin.
        let impls = file.header.declarations.implementation_ids();
        hash.number(impls.len());
        for id in impls {
            cancel.check()?;
            let occurrence = id.occurrence().expect("anonymous implementation");
            hash.number(occurrence as usize);
        }
        hash.digest(
            &file
                .header
                .names
                .facts()
                .imports
                .participation_fingerprint(),
        );
    }
    cancel.check()?;
    Ok(Some(hash.finish_digest()))
}

/// In-memory, domain-separated digests over canonical input bytes. Identity
/// encoding must not pass through `Hash`, which can use process-local digests.
pub(crate) struct SemanticHash(Blake3);

impl SemanticHash {
    pub(crate) fn new(domain: &'static str) -> Self {
        Self(Blake3::new_derive_key(domain))
    }

    pub(crate) fn number(&mut self, value: usize) {
        self.0.update(&(value as u64).to_le_bytes());
    }

    pub(crate) fn text(&mut self, value: &str) {
        self.number(value.len());
        self.0.update(value.as_bytes());
    }

    pub(crate) fn digest(&mut self, value: &Fingerprint) {
        self.0.update(value);
    }

    fn optional<T>(&mut self, value: Option<&T>, write: impl FnOnce(&mut Self, &T)) {
        self.0.update(&[u8::from(value.is_some())]);
        if let Some(value) = value {
            write(self, value);
        }
    }

    fn module(&mut self, module: &ModuleIdentity) {
        self.text(module.package().as_str());
        self.number(module.path_len());
        for segment in module.segments() {
            self.text(segment);
        }
    }

    pub(crate) fn definition(&mut self, definition: &DefinitionId) {
        self.module(definition.module());
        let segments = definition.segments();
        self.number(segments.len());
        for segment in segments {
            let kind = match segment.kind {
                DefinitionKind::Function => 0,
                DefinitionKind::Const => 1,
                DefinitionKind::Module => 2,
                DefinitionKind::Struct => 3,
                DefinitionKind::Field => 4,
                DefinitionKind::Enum => 5,
                DefinitionKind::Trait => 6,
                DefinitionKind::Impl => 7,
                DefinitionKind::Method => 8,
                DefinitionKind::Variant => 9,
                DefinitionKind::AssociatedType => 10,
                DefinitionKind::Static => 11,
                DefinitionKind::TypeAlias => 12,
                DefinitionKind::NativeType => 13,
                DefinitionKind::HostType => 14,
            };
            self.0.update(&[kind]);
            self.text(segment.name);
            self.0.update(&segment.occurrence.to_le_bytes());
        }
    }

    fn packages(&mut self, packages: &PackageEnvironment) {
        let scopes = packages.scopes();
        self.number(scopes.len());
        for (package, scope) in scopes {
            self.text(package.as_str());
            self.number(usize::from(scope.test));
            self.number(scope.dependency_aliases.len());
            for (alias, target) in &scope.dependency_aliases {
                self.text(alias);
                self.text(target.as_str());
            }
            self.optional(scope.prelude.as_ref(), Self::module);
            self.optional(scope.selection_fingerprint.as_ref(), |hash, selection| {
                hash.digest(selection.as_bytes());
            });
        }
    }

    fn const_limits(
        &mut self,
        ConstLimits {
            max_steps,
            max_depth,
        }: ConstLimits,
    ) {
        self.optional(max_steps.as_ref(), |hash, &steps| hash.number(steps));
        self.number(max_depth);
    }

    pub(crate) fn finish_digest(self) -> Fingerprint {
        *self.0.finalize().as_bytes()
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct SemanticCache {
    entries: Arc<Mutex<CacheEntries>>,
    limits: SemanticCacheLimits,
}

#[derive(Debug, Default)]
struct CacheEntries {
    signatures: Recency<Fingerprint, Arc<PureSignatures>>,
    constants: Recency<Fingerprint, Arc<PureConstants>>,
    bodies: Recency<Fingerprint, Arc<CachedBody>>,
    #[cfg(test)]
    work: CacheHits,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceCache {
    pub(super) cache: SemanticCache,
    pub(super) key: Fingerprint,
    // Stable name bindings, with changes to free function contracts since
    // this workspace key. Only present in resident views without a disk session.
    pub(super) revised: PersistentMap<DefinitionId, Fingerprint>,
    pub(super) session: Option<BodySession>,
}

#[derive(Clone, Copy)]
pub(crate) struct BodyReuse<'a> {
    workspace: &'a WorkspaceCache,
    inputs: Fingerprint,
    pub(crate) batch_functions: usize,
}

impl<'a> BodyReuse<'a> {
    pub(super) fn new(
        workspace: &'a WorkspaceCache,
        required: &[Fingerprint],
        limits: ConstLimits,
        batch_functions: usize,
    ) -> Self {
        let mut hash = SemanticHash::new("kagari sema body environment v1");
        hash.digest(&workspace.key);
        hash.number(required.len());
        for owner in required {
            hash.digest(owner);
        }
        hash.const_limits(limits);
        Self {
            workspace,
            inputs: hash.finish_digest(),
            batch_functions,
        }
    }

    pub(crate) fn key<'b>(
        self,
        owner: &'b DefinitionId,
        effective_body: Fingerprint,
        reads: impl Iterator<Item = &'b DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<Fingerprint, Cancelled> {
        let mut hash = SemanticHash::new("kagari sema body result v1");
        hash.digest(&self.inputs);
        hash.definition(owner);
        hash.digest(&effective_body);
        if !self.workspace.revised.is_empty() {
            for id in iter::once(owner).chain(reads) {
                cancel.check()?;
                if let Some(header) = self.workspace.revised.get(id) {
                    hash.definition(id);
                    hash.digest(header);
                }
            }
        }
        Ok(hash.finish_digest())
    }

    pub(crate) fn resident(self) -> bool {
        self.workspace.cache.limits.bodies != 0
    }

    pub(crate) fn session(self) -> Option<&'a BodySession> {
        self.workspace.session.as_ref()
    }

    pub(crate) fn get(self, key: &Fingerprint) -> Option<Arc<CachedBody>> {
        self.resident().then(|| self.workspace.body(key)).flatten()
    }

    pub(crate) fn publish(
        self,
        key: Fingerprint,
        body: CachedBody,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.workspace.publish_body(key, body, cancel)
    }

    #[cfg(test)]
    pub(crate) fn count_hit(self) {
        self.workspace.count_body();
    }
}

#[derive(Debug)]
pub(crate) struct CachedBody {
    pub(crate) facts: Arc<BodyCheckResult>,
    /// Diagnostic-bearing bodies require the same bytes within their owner's
    /// extent. A uniform source shift preserves every relative byte subrange.
    pub(crate) diagnostic_geometry: Option<Fingerprint>,
}

impl WorkspaceCache {
    pub(super) fn signatures(&self) -> Option<Arc<PureSignatures>> {
        if self.cache.limits().signatures == 0 {
            return None;
        }
        self.cache
            .entries
            .lock()
            .unwrap()
            .signatures
            .get(&self.key)
            .cloned()
    }

    pub(super) fn publish_signatures(
        &self,
        value: PureSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache.publish(
            |cache| &mut cache.signatures,
            self.cache.limits.signatures,
            self.key,
            Arc::new(value),
            cancel,
        )
    }

    pub(super) fn constant_key(
        &self,
        owner: &ModuleIdentity,
        consts: Fingerprint,
        limits: ConstLimits,
    ) -> Fingerprint {
        let mut hash = SemanticHash::new("kagari sema constant owner v1");
        hash.digest(&self.key);
        hash.module(owner);
        hash.digest(&consts);
        hash.const_limits(limits);
        hash.finish_digest()
    }

    pub(super) fn constants(&self, key: &Fingerprint) -> Option<Arc<PureConstants>> {
        if self.cache.limits().constant_owners == 0 {
            return None;
        }
        self.cache
            .entries
            .lock()
            .unwrap()
            .constants
            .get(key)
            .cloned()
    }

    pub(super) fn publish_constants(
        &self,
        key: Fingerprint,
        value: Arc<PureConstants>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache.publish(
            |cache| &mut cache.constants,
            self.cache.limits.constant_owners,
            key,
            value,
            cancel,
        )
    }

    fn body(&self, key: &Fingerprint) -> Option<Arc<CachedBody>> {
        self.cache.entries.lock().unwrap().bodies.get(key).cloned()
    }

    fn publish_body(
        &self,
        key: Fingerprint,
        value: CachedBody,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache.publish(
            |cache| &mut cache.bodies,
            self.cache.limits.bodies,
            key,
            Arc::new(value),
            cancel,
        )
    }
}

impl SemanticCache {
    pub(super) fn new(limits: SemanticCacheLimits) -> Self {
        Self {
            entries: Arc::default(),
            limits,
        }
    }

    pub(super) fn limits(&self) -> SemanticCacheLimits {
        self.limits
    }

    fn publish<T>(
        &self,
        tier: impl FnOnce(&mut CacheEntries) -> &mut Recency<Fingerprint, Arc<T>>,
        capacity: usize,
        key: Fingerprint,
        item: Arc<T>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        cancel.check()?;
        if capacity == 0 {
            return Ok(());
        }
        let removed = {
            let mut cache = self.entries.lock().unwrap();
            cancel.check()?;
            let entries = tier(&mut cache);
            let replaced = entries.insert(key, item);
            if entries.len() > capacity {
                observe::count("sema.memory_evictions", 1);
                entries.pop_oldest()
            } else {
                replaced
            }
        };
        // A cache entry may own many typed facts; deallocate it outside the lock.
        drop(removed);
        Ok(())
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CacheHits {
    pub signatures: usize,
    pub type_surfaces: usize,
    pub constants: usize,
    pub bodies: usize,
}

#[cfg(test)]
impl SemanticCache {
    pub(super) fn hits(&self) -> CacheHits {
        self.entries.lock().unwrap().work
    }
}

#[cfg(test)]
impl WorkspaceCache {
    pub(super) fn count_signatures(&self, count: usize) {
        self.cache.entries.lock().unwrap().work.signatures += count;
    }

    pub(super) fn count_type_surfaces(&self) {
        self.cache.entries.lock().unwrap().work.type_surfaces += 1;
    }

    pub(super) fn count_const(&self) {
        self.cache.entries.lock().unwrap().work.constants += 1;
    }

    fn count_body(&self) {
        self.cache.entries.lock().unwrap().work.bodies += 1;
    }
}
