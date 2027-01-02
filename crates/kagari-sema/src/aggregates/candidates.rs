//! Canonical member arenas and compressed candidate buckets for one frozen catalog.

use super::{
    CatalogView, InherentConstSignature, InherentMethodSignature, ModuleBuilder, ModuleIndexes,
    implementations::ImplementationSignature,
    reachability::{ActiveModuleFilter, ModuleIdx},
};
use crate::{declarations::Declaration, typeck::GenericBounds};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use rpds::RedBlackTreeMapSync;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, HashMap, HashSet},
    hash::Hash,
    iter,
    marker::PhantomData,
    sync::Arc,
};

/// A root constructor only: applied arguments and constraints still require matching.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum TypeHead<Name = DefinitionId> {
    Builtin(BuiltinType),
    Nominal(Name),
    Array,
    Tuple(u32),
    Function(u32),
}

pub(crate) fn type_head(ty: &Ty) -> Option<TypeHead> {
    Some(match ty.kind() {
        TyKind::Builtin(kind) => TypeHead::Builtin(*kind),
        TyKind::Host(ty)
        | TyKind::Struct(ty)
        | TyKind::ValueStruct(ty)
        | TyKind::Enum(ty)
        | TyKind::NativeObject(ty)
        | TyKind::Trait(ty) => TypeHead::Nominal(ty.declaration.clone()),
        TyKind::Array(_) => TypeHead::Array,
        TyKind::Tuple(items) => TypeHead::Tuple(u32::try_from(items.len()).ok()?),
        TyKind::Function { params, .. } => TypeHead::Function(u32::try_from(params.len()).ok()?),
        TyKind::Parameter(_)
        | TyKind::SelfType(_)
        | TyKind::Projection { .. }
        | TyKind::Infer(_)
        | TyKind::Unknown
        | TyKind::Error => return None,
    })
}

/// Reads are attached to a completed module, never to a winning proof.
/// A missing receiver head reads the entire trait. Every known receiver
/// also reads its trait's blanket bucket, even when both are empty.
#[derive(Debug, Default)]
pub(crate) struct CandidateReads(HashMap<DefinitionId, HashSet<Option<TypeHead>>>);

impl CandidateReads {
    pub(crate) fn affected(
        &self,
        changes: &Self,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        for (id, receivers) in &self.0 {
            cancel.check()?;
            let Some(changed) = changes.0.get(id) else {
                continue;
            };
            if receivers.contains(&None) || changed.contains(&None) {
                return Ok(true);
            }
            for head in receivers {
                cancel.check()?;
                if changed.contains(head) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(crate) fn changed(&mut self, implementation: &ImplementationSignature) {
        self.0
            .entry(implementation.trait_type.declaration.clone())
            .or_default()
            .insert(type_head(&implementation.for_type));
    }
}

/// An arena-specific handle; the index is also its canonical merge ordinal.
struct MemberRef<T> {
    module: ModuleIdx,
    index: u32,
    arena: PhantomData<fn() -> T>,
}

impl<T> Copy for MemberRef<T> {}

impl<T> Clone for MemberRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(Clone, Copy)]
struct PoolRange {
    start: u32,
    len: u32,
}

impl PoolRange {
    fn get<T>(self, entries: &[T]) -> &[T] {
        let start = self.start as usize;
        &entries[start..start + self.len as usize]
    }
}

fn ordinal(index: usize) -> u32 {
    u32::try_from(index).expect("candidate storage exceeds u32")
}

struct Buckets<K, T> {
    ranges: HashMap<K, PoolRange>,
    entries: Box<[MemberRef<T>]>,
}

impl<K: Eq + Hash, T> Buckets<K, T> {
    fn freeze(
        source: HashMap<K, Vec<MemberRef<T>>>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut ranges = HashMap::with_capacity(source.len());
        let mut entries = Vec::new();
        for (key, bucket) in source {
            let start = ordinal(entries.len());
            let len = ordinal(bucket.len());
            for member in bucket {
                cancel.check()?;
                entries.push(member);
            }
            ranges.insert(key, PoolRange { start, len });
        }
        Ok(Self {
            ranges,
            entries: entries.into_boxed_slice(),
        })
    }

    fn get(&self, key: &K) -> &[MemberRef<T>] {
        self.ranges
            .get(key)
            .map_or(&[], |range| range.get(&self.entries))
    }
}

#[derive(Clone)]
struct Arena<T> {
    records: Arc<[T]>,
    all: Arc<[MemberRef<T>]>,
    by_id: Arc<HashMap<DefinitionId, MemberRef<T>>>,
    // Buckets and canonical slots survive a body edit. Only records with
    // locations in the changed module need to be replaced.
    current: RedBlackTreeMapSync<ModuleIdx, (usize, Arc<[T]>)>,
}

impl<T> Arena<T> {
    fn replace(
        &mut self,
        module: ModuleIdx,
        items: BTreeMap<DefinitionId, T>,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        if items.len() != self.in_module(module).len() {
            return Ok(false);
        }
        if items.is_empty() {
            return Ok(true);
        }
        let start = self.all.partition_point(|entry| entry.module < module);
        for (index, id) in items.keys().enumerate() {
            cancel.check()?;
            if !self
                .by_id
                .get(id)
                .is_some_and(|slot| slot.module == module && slot.index as usize == start + index)
            {
                return Ok(false);
            }
        }
        self.current
            .insert_mut(module, (start, items.into_values().collect()));
        Ok(true)
    }

    fn get(&self, member: MemberRef<T>) -> &T {
        let index = member.index as usize;
        match self.current.get(&member.module) {
            Some((start, rows)) => &rows[index - start],
            None => &self.records[index],
        }
    }

    fn by_id(&self, id: &DefinitionId, filter: &ActiveModuleFilter<'_>) -> Option<&T> {
        let member = *self.by_id.get(id)?;
        filter
            .contains_ordinal(member.module)
            .then(|| self.get(member))
    }

    fn in_module(&self, module: ModuleIdx) -> &[T] {
        if let Some((_, rows)) = self.current.get(&module) {
            return rows;
        }
        let start = self.all.partition_point(|entry| entry.module < module);
        let len = self.all[start..].partition_point(|entry| entry.module == module);
        &self.records[start..start + len]
    }

    fn visible<'a, 'graph, F: Borrow<ActiveModuleFilter<'graph>>>(
        &'a self,
        filter: F,
    ) -> impl Iterator<Item = &'a T> + use<'a, 'graph, T, F> {
        let restricted = ActiveModuleFilter::restricted_ordinals(filter);
        let unrestricted = restricted
            .is_none()
            .then(|| self.all.iter().map(|&member| self.get(member)));
        unrestricted
            .into_iter()
            .flatten()
            .chain(restricted.into_iter().flatten().flat_map(move |module| {
                // Full enumerations of a scoped catalog still visit only its
                // selected modules, rather than scanning the workspace arena.
                self.in_module(module).iter()
            }))
    }
}

struct DraftArena<T, K> {
    records: Vec<T>,
    all: Vec<MemberRef<T>>,
    by_id: HashMap<DefinitionId, MemberRef<T>>,
    buckets: HashMap<K, Vec<MemberRef<T>>>,
}

impl<T, K> Default for DraftArena<T, K> {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            all: Vec::new(),
            by_id: HashMap::new(),
            buckets: HashMap::new(),
        }
    }
}

impl<T, K: Eq + Hash> DraftArena<T, K> {
    fn push(&mut self, module: ModuleIdx, id: DefinitionId, item: T) -> MemberRef<T> {
        let member = MemberRef {
            module,
            index: ordinal(self.records.len()),
            arena: PhantomData,
        };
        self.records.push(item);
        self.all.push(member);
        self.by_id.insert(id, member);
        member
    }

    fn bucket(&mut self, key: K, member: MemberRef<T>) {
        self.buckets.entry(key).or_default().push(member);
    }

    fn freeze(self, cancel: &CancellationToken) -> Result<(Arena<T>, Buckets<K, T>), Cancelled> {
        let arena = Arena {
            records: self.records.into(),
            all: self.all.into(),
            by_id: Arc::new(self.by_id),
            current: Default::default(),
        };
        Ok((arena, Buckets::freeze(self.buckets, cancel)?))
    }
}

#[derive(PartialEq, Eq, Hash)]
enum TraitBucket {
    All,
    Receiver(Option<TypeHead>),
    FirstInput(Option<TypeHead>),
}

// A dynamic interface can canonicalize to Error during proof, even when
// its declaration differs. Keep it with the unresolved input patterns.
fn input_head(application: &NominalTy) -> Option<TypeHead> {
    let input = application.arguments.first()?;
    if matches!(input.kind(), TyKind::Trait(_)) {
        return None;
    }
    type_head(input)
}

type TraitKey = (DefinitionId, TraitBucket);
type InherentConst = (DefinitionId, InherentConstSignature);

#[derive(Default)]
pub(super) struct CandidateBuilder {
    implementations: DraftArena<ImplementationSignature, TraitKey>,
    receivers: HashMap<Option<TypeHead>, Vec<MemberRef<ImplementationSignature>>>,
    methods: DraftArena<InherentMethodSignature, Option<TypeHead>>,
    consts: DraftArena<InherentConst, Option<TypeHead>>,
}

impl CandidateBuilder {
    /// Call in canonical module order; the draft maps supply definition order within a module.
    pub(super) fn add_module(
        &mut self,
        module: ModuleIdx,
        draft: ModuleBuilder,
        cancel: &CancellationToken,
    ) -> Result<ModuleIndexes, Cancelled> {
        for (id, implementation) in draft.implementations {
            cancel.check()?;
            let trait_id = implementation.trait_type.declaration.clone();
            let head = type_head(&implementation.for_type);
            // A zero-argument trait is never queried by input. An open
            // argument on a parameterized trait still needs its wildcard.
            let input = (!implementation.trait_type.arguments.is_empty())
                .then(|| TraitBucket::FirstInput(input_head(&implementation.trait_type)));
            let member = self.implementations.push(module, id, implementation);
            self.receivers.entry(head.clone()).or_default().push(member);
            if let Some(input) = input {
                self.implementations
                    .bucket((trait_id.clone(), input), member);
            }
            self.implementations
                .bucket((trait_id.clone(), TraitBucket::All), member);
            self.implementations
                .bucket((trait_id, TraitBucket::Receiver(head)), member);
        }
        for (id, method) in draft.inherent_methods {
            cancel.check()?;
            let head = type_head(&method.owner);
            let member = self.methods.push(module, id, method);
            self.methods.bucket(head, member);
        }
        for (id, item) in draft.inherent_consts {
            cancel.check()?;
            let head = type_head(&item.owner);
            let member = self.consts.push(module, id.clone(), (id, item));
            self.consts.bucket(head, member);
        }
        Ok(draft.indexes)
    }

    pub(super) fn freeze(self, cancel: &CancellationToken) -> Result<CandidateIndexes, Cancelled> {
        let (implementations, trait_buckets) = self.implementations.freeze(cancel)?;
        let (methods, method_buckets) = self.methods.freeze(cancel)?;
        let (consts, const_buckets) = self.consts.freeze(cancel)?;
        Ok(CandidateIndexes {
            implementations,
            trait_buckets: Arc::new(trait_buckets),
            receiver_buckets: Arc::new(Buckets::freeze(self.receivers, cancel)?),
            methods,
            method_buckets: Arc::new(method_buckets),
            consts,
            const_buckets: Arc::new(const_buckets),
        })
    }
}

#[derive(Clone)]
pub(super) struct CandidateIndexes {
    implementations: Arena<ImplementationSignature>,
    trait_buckets: Arc<Buckets<TraitKey, ImplementationSignature>>,
    receiver_buckets: Arc<Buckets<Option<TypeHead>, ImplementationSignature>>,
    methods: Arena<InherentMethodSignature>,
    method_buckets: Arc<Buckets<Option<TypeHead>, InherentMethodSignature>>,
    consts: Arena<InherentConst>,
    const_buckets: Arc<Buckets<Option<TypeHead>, InherentConst>>,
}

impl CandidateIndexes {
    pub(super) fn rebind(
        &mut self,
        ordinal: ModuleIdx,
        module: ModuleBuilder,
        cancel: &CancellationToken,
    ) -> Result<Option<ModuleIndexes>, Cancelled> {
        if !self
            .implementations
            .replace(ordinal, module.implementations, cancel)?
            || !self
                .methods
                .replace(ordinal, module.inherent_methods, cancel)?
            || !self.consts.replace(
                ordinal,
                module
                    .inherent_consts
                    .into_iter()
                    .map(|(id, item)| (id.clone(), (id, item)))
                    .collect(),
                cancel,
            )?
        {
            return Ok(None);
        }
        Ok(Some(module.indexes))
    }

    /// Only during catalog construction. Constraints never enter the header buckets.
    pub(super) fn implementation_bounds_mut(&mut self, id: &DefinitionId) -> &mut GenericBounds {
        let slot = self.implementations.by_id[id];
        &mut Arc::get_mut(&mut self.implementations.records).expect("unpublished candidates")
            [slot.index as usize]
            .bounds
    }

    fn trait_candidates<'a, 'probe, F>(
        &'a self,
        id: &DefinitionId,
        head: Option<TypeHead>,
        input: Option<TypeHead>,
        filter: &'probe ActiveModuleFilter<'probe>,
        check: F,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe, F>
    where
        F: FnMut() -> Result<(), Cancelled> + 'probe,
        'a: 'probe,
    {
        let (exact, wildcard) = if let Some(head) = head.clone() {
            (
                self.trait_buckets
                    .get(&(id.clone(), TraitBucket::Receiver(Some(head)))),
                self.trait_buckets
                    .get(&(id.clone(), TraitBucket::Receiver(None))),
            )
        } else {
            (
                self.trait_buckets.get(&(id.clone(), TraitBucket::All)),
                &[][..],
            )
        };
        // Search the smaller ordered list. Check the other constructor
        // only after polling cancellation and applying visibility.
        let (exact, wildcard, remaining) = if let Some(input) = input {
            let same = self
                .trait_buckets
                .get(&(id.clone(), TraitBucket::FirstInput(Some(input.clone()))));
            let open = self
                .trait_buckets
                .get(&(id.clone(), TraitBucket::FirstInput(None)));
            if same.len() + open.len() < exact.len() + wildcard.len() {
                (same, open, TraitBucket::Receiver(head))
            } else {
                (exact, wildcard, TraitBucket::FirstInput(Some(input)))
            }
        } else {
            (exact, wildcard, TraitBucket::All)
        };
        let entries = merge_by(exact, wildcard, |member| member.index);
        checked(&self.implementations, entries, filter, check).filter(move |candidate| {
            let Ok(candidate) = candidate else {
                return true;
            };
            match &remaining {
                TraitBucket::FirstInput(Some(wanted)) => {
                    input_head(&candidate.trait_type).is_none_or(|actual| &actual == wanted)
                }
                TraitBucket::Receiver(Some(wanted)) => {
                    type_head(&candidate.for_type).is_none_or(|actual| &actual == wanted)
                }
                _ => true,
            }
        })
    }

    pub(super) fn implementations<'a, 'graph, F: Borrow<ActiveModuleFilter<'graph>>>(
        &'a self,
        filter: F,
    ) -> impl Iterator<Item = &'a ImplementationSignature> + use<'a, 'graph, F> {
        self.implementations.visible(filter)
    }
}

fn inherent_refs<'a, K, T>(
    arena: &'a Arena<T>,
    buckets: &'a Buckets<Option<K>, T>,
    head: Option<K>,
) -> impl Iterator<Item = MemberRef<T>> + use<'a, K, T>
where
    K: Eq + Hash,
{
    let (exact, wildcard) = if head.is_some() {
        (buckets.get(&head), buckets.get(&None))
    } else {
        (arena.all.as_ref(), &[][..])
    };
    merge_by(exact, wildcard, |member| member.index)
}

pub(super) fn merge_by<'a, T: Copy, K: Ord>(
    mut exact: &'a [T],
    mut wildcard: &'a [T],
    key: impl Fn(&T) -> K,
) -> impl Iterator<Item = T> {
    iter::from_fn(move || {
        let source = match (exact.first(), wildcard.first()) {
            (Some(a), Some(b)) if key(a) < key(b) => &mut exact,
            (_, Some(_)) => &mut wildcard,
            _ => &mut exact,
        };
        let (&member, rest) = source.split_first()?;
        *source = rest;
        Some(member)
    })
}

fn checked<'a, 'probe, T>(
    arena: &'a Arena<T>,
    entries: impl Iterator<Item = MemberRef<T>> + 'probe,
    filter: &'probe ActiveModuleFilter<'probe>,
    mut check: impl FnMut() -> Result<(), Cancelled> + 'probe,
) -> impl Iterator<Item = Result<&'a T, Cancelled>> + 'probe
where
    'a: 'probe,
{
    let mut entries = Some(entries);
    iter::from_fn(move || {
        for candidate in entries.as_mut()? {
            if let Err(error) = check() {
                entries = None;
                return Some(Err(error));
            }
            if filter.contains_ordinal(candidate.module) {
                return Some(Ok(arena.get(candidate)));
            }
        }
        entries = None;
        None
    })
}

impl<'a> CatalogView<'a> {
    fn read_candidates(&self, id: &DefinitionId, head: Option<TypeHead>) -> Option<TypeHead> {
        if let Some(reads) = self.reads.borrow_mut().as_mut()
            && reads.0.entry(id.clone()).or_default().insert(head.clone())
        {
            observe::count("sema.candidate_reads", 1);
        }
        head
    }

    /// A lookup across traits or an untraced memo cannot prove a narrower read.
    pub(crate) fn require_all_candidates(&self) {
        self.reads.take();
    }

    /// All visible implementation declarations in canonical definition order.
    pub fn implementations(&self) -> impl Iterator<Item = &'a ImplementationSignature> {
        self.require_all_candidates();
        self.indexes.candidates.implementations(&self.filter)
    }

    /// Raw headers for receiver-only discovery, before checking substitutions.
    /// This lookup requires equality with the written receiver after substitution.
    /// A fixed outer constructor survives that substitution, so a receiver
    /// without a head can only match a header in the wildcard bucket.
    pub(super) fn receiver_implementations<'probe>(
        &'probe self,
        receiver: &Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        // A newly added trait can supply the first matching implementation.
        self.require_all_candidates();
        let candidates = &self.indexes.candidates;
        let buckets = &candidates.receiver_buckets;
        let exact = match type_head(receiver) {
            Some(head) => buckets.get(&Some(head)),
            None => &[],
        };
        let entries = merge_by(exact, buckets.get(&None), |member| member.index);
        checked(&candidates.implementations, entries, &self.filter, || {
            cancel.check()
        })
    }

    /// Visible trait implementations whose declared receiver has this nominal head.
    /// Includes derived and generic headers. Unlike receiver matching, this
    /// excludes blanket parameters and does not prove applicability to an instance.
    pub fn declared_receiver_implementations<'probe>(
        &'probe self,
        id: &DefinitionId,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        self.require_all_candidates();
        let candidates = &self.indexes.candidates;
        let entries = candidates
            .receiver_buckets
            .get(&Some(TypeHead::Nominal(id.clone())));
        checked(
            &candidates.implementations,
            entries.iter().copied(),
            &self.filter,
            || cancel.check(),
        )
    }

    /// Borrows the visible implementation declarations owned by one module.
    pub fn implementations_in(&self, owner: &ModuleIdentity) -> &'a [ImplementationSignature] {
        self.require_all_candidates();
        let Some(ordinal) = self.filter.visible_ordinal(owner) else {
            return &[];
        };
        self.indexes.candidates.implementations.in_module(ordinal)
    }

    /// Enumerates visible declarations implementing this exact trait identity.
    /// Generic receiver patterns remain symbolic. This checks membership without
    /// proving that the implementation applies to any particular receiver type.
    pub fn declared_trait_implementations<'probe>(
        &'probe self,
        id: &DefinitionId,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        self.trait_implementations(id, None, cancel)
    }

    /// Find a visible implementation by canonical definition identity.
    pub fn implementation_signature(
        &self,
        id: &DefinitionId,
    ) -> Option<&'a ImplementationSignature> {
        self.require_all_candidates();
        self.indexes
            .candidates
            .implementations
            .by_id(id, &self.filter)
    }

    /// Scan raw receiver buckets without canonicalizing the receiver or charging a proof budget.
    pub(super) fn trait_implementations<'probe>(
        &'probe self,
        id: &DefinitionId,
        receiver: Option<&Ty>,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        let candidates = &self.indexes.candidates;
        let head = self.read_candidates(id, receiver.and_then(type_head));
        candidates.trait_candidates(id, head, None, &self.filter, || cancel.check())
    }

    /// Prune only disjoint constructors, not unsolved arguments. Unlike proof,
    /// inference must compare the original shapes before committing equalities.
    /// Projection normalization may fail for the whole application or introduce
    /// other dependencies, including via substitution into a receiver pattern.
    pub(crate) fn inference_candidates<'probe>(
        &'probe self,
        application: &NominalTy,
        receiver: &Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        let id = &application.declaration;
        let (head, input) = if receiver.contains_projection()
            || application.arguments.iter().any(Ty::contains_projection)
            || application
                .associated_types
                .values()
                .any(Ty::contains_projection)
        {
            (None, None)
        } else {
            let head = match receiver.kind() {
                TyKind::Trait(_) => None,
                _ => type_head(receiver),
            };
            (head, input_head(application))
        };
        self.indexes.candidates.trait_candidates(
            id,
            self.read_candidates(id, head),
            input,
            &self.filter,
            || cancel.check(),
        )
    }

    /// Prove that a closed, checked application can only use the intrinsic.
    /// Even a potential blanket candidate makes the answer conservative.
    pub fn exclusively_intrinsic(
        &self,
        application: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> bool {
        self.implementation_candidates(application, receiver, cancel)
            .next()
            .is_none()
            && self.intrinsic_implementation(application, receiver, &Default::default(), cancel)
    }

    pub(super) fn implementation_candidates<'probe>(
        &'probe self,
        application: &NominalTy,
        receiver: &Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a ImplementationSignature, Cancelled>> + use<'a, 'probe>
    {
        // An invalid trait receiver can canonicalize to Error, so all heads
        // must remain eligible in that case.
        let canonical;
        let receiver = if matches!(receiver.kind(), TyKind::Trait(_)) {
            canonical = self.canonical_value_type(receiver);
            &canonical
        } else {
            receiver
        };
        let candidates = &self.indexes.candidates;
        candidates.trait_candidates(
            &application.declaration,
            self.read_candidates(&application.declaration, type_head(receiver)),
            input_head(application),
            &self.filter,
            || cancel.check(),
        )
    }

    /// Find a visible inherent method by canonical definition identity.
    pub fn inherent_method_by_id(&self, id: &DefinitionId) -> Option<&'a InherentMethodSignature> {
        self.indexes.candidates.methods.by_id(id, &self.filter)
    }

    /// All visible inherent methods in canonical definition order.
    pub fn inherent_methods(&self) -> impl Iterator<Item = &'a InherentMethodSignature> {
        self.indexes.candidates.methods.visible(&self.filter)
    }

    /// Checks the associated value namespace of a variant or inherent constant.
    /// Includes specialized and wildcard headers without proving applicability
    /// to one instance. Returns `None` when the receiver cannot be identified.
    pub fn associated_value_name_in_use(
        &self,
        member: &DefinitionId,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<bool>, Cancelled> {
        cancel.check()?;
        let head = if let Some(variant) = self.variant(member) {
            Some(TypeHead::Nominal(variant.owner.clone()))
        } else {
            self.inherent_const_by_id(member)
                .and_then(|item| type_head(&item.owner))
        };
        let Some(head) = head else {
            return Ok(None);
        };
        if let TypeHead::Nominal(id) = &head
            && let Some(item) = self.enumeration(id)
        {
            for variant in &item.variants {
                cancel.check()?;
                if variant.name == name {
                    return Ok(Some(true));
                }
            }
        }
        for method in self.methods_for_head(Some(head.clone()), cancel) {
            if method?.site.name == name {
                return Ok(Some(true));
            }
        }
        for constant in self.consts_for_head(Some(head), cancel) {
            if constant?.1.site.name == name {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    /// Visible receiver candidates in definition order. Callers still check access and bounds.
    pub fn inherent_methods_for<'probe>(
        &'probe self,
        receiver: &Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>> + use<'a, 'probe>
    {
        self.methods_for_head(type_head(receiver), cancel)
    }

    pub(crate) fn methods_for_head<'probe>(
        &'probe self,
        head: Option<TypeHead>,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<&'a InherentMethodSignature, Cancelled>> + use<'a, 'probe>
    {
        let candidates = &self.indexes.candidates;
        checked(
            &candidates.methods,
            inherent_refs(&candidates.methods, &candidates.method_buckets, head),
            &self.filter,
            || cancel.check(),
        )
    }

    /// Original declaration site of a directly selected visible inherent constant.
    pub fn inherent_const_site(&self, id: DefinitionId) -> Option<&'a Declaration> {
        self.inherent_const_by_id(&id).map(|item| &item.site)
    }

    pub(crate) fn inherent_const_by_id(
        &self,
        id: &DefinitionId,
    ) -> Option<&'a InherentConstSignature> {
        self.indexes
            .candidates
            .consts
            .by_id(id, &self.filter)
            .map(|(_, item)| item)
    }

    pub(crate) fn inherent_consts(
        &self,
    ) -> impl Iterator<Item = (&'a DefinitionId, &'a InherentConstSignature)> {
        self.indexes
            .candidates
            .consts
            .visible(&self.filter)
            .map(|(id, item)| (id, item))
    }

    pub(crate) fn inherent_consts_for<'probe>(
        &'probe self,
        receiver: &Ty,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>
    + use<'a, 'probe> {
        self.consts_for_head(type_head(receiver), cancel)
    }

    pub(crate) fn consts_for_head<'probe>(
        &'probe self,
        head: Option<TypeHead>,
        cancel: &'probe CancellationToken,
    ) -> impl Iterator<Item = Result<(&'a DefinitionId, &'a InherentConstSignature), Cancelled>>
    + use<'a, 'probe> {
        let candidates = &self.indexes.candidates;
        checked(
            &candidates.consts,
            inherent_refs(&candidates.consts, &candidates.const_buckets, head),
            &self.filter,
            || cancel.check(),
        )
        .map(|result| result.map(|(id, item)| (id, item)))
    }
}

#[cfg(test)]
mod tests;
