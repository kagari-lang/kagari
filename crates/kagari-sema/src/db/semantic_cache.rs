//! Bounded session storage for semantic products without source units or lowering IDs.

use crate::{
    analysis::inputs::AnalysisInputs,
    db::{declarations::ModuleEntry, signatures::PureSignatures},
    typeck::{const_budget::ConstLimits, constant_facts::PureConstants, table::BodyCheckResult},
};
use blake3::Hasher as Blake3;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_hir::collections::HashMap;
use kagari_source::{identity::FileId, package::PackageEnvironment};
use kagari_syntax::parser::ParseLimits;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

pub(crate) type Fingerprint = [u8; 32];

const SIGNATURE_CAPACITY: usize = 4;
const CONSTANT_OWNER_CAPACITY: usize = 128;
const BODY_CAPACITY: usize = 512;

#[cfg(test)]
mod tests;

/// A workspace digest deliberately excludes const limits (a separate Tier 2b input)
/// and all source-unit identities. The declaration/catalog work still runs per view.
pub(super) fn workspace_key(
    modules: &BTreeMap<FileId, ModuleEntry>,
    packages: &PackageEnvironment,
    inputs: &AnalysisInputs,
    cancel: &CancellationToken,
) -> Result<Option<Fingerprint>, Cancelled> {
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
    for file in modules.values() {
        cancel.check()?;
        // Recovery and duplicate declarations need their original lookup/order rules;
        // an equal lowered structural hash alone does not prove equivalent recovery.
        if !file.diagnostics.is_empty() || !file.parsed.physical_diagnostics().is_empty() {
            return Ok(None);
        }
        hash.module(file.source().module_identity());
        hash.digest(&file.header.lowered.module.items_fingerprint());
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

    pub(super) fn digest(&mut self, value: &Fingerprint) {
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

    pub(super) fn definition(&mut self, definition: &DefinitionId) {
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
        self.number(max_steps);
        self.number(max_depth);
    }

    pub(crate) fn finish_digest(self) -> Fingerprint {
        *self.0.finalize().as_bytes()
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct SemanticCache(Arc<Mutex<CacheEntries>>);

#[derive(Debug, Default)]
struct CacheEntries {
    signatures: Fifo<PureSignatures, SIGNATURE_CAPACITY>,
    constants: Fifo<PureConstants, CONSTANT_OWNER_CAPACITY>,
    bodies: Fifo<CachedBody, BODY_CAPACITY>,
    #[cfg(test)]
    work: CacheHits,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceCache {
    pub(super) cache: SemanticCache,
    pub(super) key: Fingerprint,
}

#[derive(Clone, Copy)]
pub(crate) struct BodyReuse<'a> {
    workspace: &'a WorkspaceCache,
    inputs: Fingerprint,
}

impl<'a> BodyReuse<'a> {
    pub(super) fn new(
        workspace: &'a WorkspaceCache,
        required: &[Fingerprint],
        limits: ConstLimits,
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
        }
    }

    pub(crate) fn key(self, owner: &DefinitionId, effective_body: Fingerprint) -> Fingerprint {
        let mut hash = SemanticHash::new("kagari sema body result v1");
        hash.digest(&self.inputs);
        hash.definition(owner);
        hash.digest(&effective_body);
        hash.finish_digest()
    }

    pub(crate) fn get(self, key: &Fingerprint) -> Option<Arc<CachedBody>> {
        self.workspace.body(key)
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
        self.cache.0.lock().unwrap().signatures.get(&self.key)
    }

    pub(super) fn publish_signatures(
        &self,
        value: PureSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache.publish(
            |cache| &mut cache.signatures,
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
        self.cache.0.lock().unwrap().constants.get(key)
    }

    pub(super) fn publish_constants(
        &self,
        key: Fingerprint,
        value: Arc<PureConstants>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache
            .publish(|cache| &mut cache.constants, key, value, cancel)
    }

    fn body(&self, key: &Fingerprint) -> Option<Arc<CachedBody>> {
        self.cache.0.lock().unwrap().bodies.get(key)
    }

    fn publish_body(
        &self,
        key: Fingerprint,
        value: CachedBody,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        self.cache
            .publish(|cache| &mut cache.bodies, key, Arc::new(value), cancel)
    }
}

impl SemanticCache {
    fn publish<T, const N: usize>(
        &self,
        tier: impl FnOnce(&mut CacheEntries) -> &mut Fifo<T, N>,
        key: Fingerprint,
        item: Arc<T>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let evicted = {
            let mut cache = self.0.lock().unwrap();
            cancel.check()?;
            tier(&mut cache).insert(key, item)
        };
        // A cache entry may own many typed facts; deallocate it outside the lock.
        drop(evicted);
        Ok(())
    }
}

#[derive(Debug)]
struct Fifo<T, const CAPACITY: usize> {
    entries: HashMap<Fingerprint, Arc<T>>,
    order: VecDeque<Fingerprint>,
}

impl<T, const CAPACITY: usize> Default for Fifo<T, CAPACITY> {
    fn default() -> Self {
        Self {
            entries: HashMap::default(),
            order: VecDeque::new(),
        }
    }
}

impl<T, const CAPACITY: usize> Fifo<T, CAPACITY> {
    fn get(&self, key: &Fingerprint) -> Option<Arc<T>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: Fingerprint, item: Arc<T>) -> Option<Arc<T>> {
        if let Some(replaced) = self.entries.insert(key, item) {
            return Some(replaced);
        }
        self.order.push_back(key);
        if self.order.len() > CAPACITY {
            let oldest = self.order.pop_front().expect("full semantic cache");
            return self.entries.remove(&oldest);
        }
        None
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
        self.0.lock().unwrap().work
    }
}

#[cfg(test)]
impl WorkspaceCache {
    pub(super) fn count_signatures(&self, count: usize) {
        self.cache.0.lock().unwrap().work.signatures += count;
    }

    pub(super) fn count_type_surfaces(&self) {
        self.cache.0.lock().unwrap().work.type_surfaces += 1;
    }

    pub(super) fn count_const(&self) {
        self.cache.0.lock().unwrap().work.constants += 1;
    }

    fn count_body(&self) {
        self.cache.0.lock().unwrap().work.bodies += 1;
    }
}
