//! P4 lexical authority. Only ordinary application grants survive publication.
//! Exact children keep their checked access with the body that owns them.

#[cfg(test)]
mod tests;

use super::{Function, Patch};
use crate::{
    catalog::check,
    program::{
        CompactFunction, ModuleRef,
        contract::{BodyRole, Row},
    },
    verify::{Record, Rule, VerifyError},
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::visibility::Visibility;
use rpds::HashTrieSetSync;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy)]
pub(super) struct Witness<'a> {
    pub(super) identity: &'a ConcreteFunctionIdentity,
    pub(super) access: Visibility,
}

impl Witness<'_> {
    fn matches(self, body: &CompactFunction) -> bool {
        // Declaration identity includes the kind, full opaque path and module.
        self.identity.declaration == body.identity.declaration
            && self.identity.arguments.len() == body.identity.arguments.len()
            && self.access == body.access
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Installed<'a> {
    pub(super) witness: Option<Witness<'a>>,
    pub(super) permitted: &'a HashTrieSetSync<ConcreteFunctionIdentity>,
}

#[derive(Debug, Default)]
pub(super) struct Resolved {
    /// Installed local operands only. An empty list denies all supplied bodies.
    pub(super) permitted: HashMap<Row, Vec<FunctionRef>>,
    /// Extensions of installed rows. New cells carry their grants in Static.
    pub(super) additions: HashMap<Row, Vec<(ConcreteFunctionIdentity, Visibility)>>,
}

const ALLOCATION: VerifyError = VerifyError::Limit("patch local grants");

fn push<T>(items: &mut Vec<T>, item: T) -> Result<(), VerifyError> {
    items.try_reserve(1).map_err(|_| ALLOCATION)?;
    items.push(item);
    Ok(())
}

/// P3 has already resolved Key uniqueness, owners and replacement access.
/// The caller supplies independent evidence only for otherwise unproved
/// lexical ownership. It cannot override malformed or unrooted grants.
pub(super) fn resolve<'a>(
    patch: &Patch,
    decoded: &[Vec<DecodedInstruction>],
    installed: impl Fn(Row) -> Option<Installed<'a>>,
    authorized: impl Fn(Row, &[FunctionRef]) -> bool,
    cancel: &CancellationToken,
) -> Result<Resolved, VerifyError> {
    check(cancel)?;
    let mut graph = Lexical {
        patch,
        decoded,
        cancel,
        parents: Vec::new(),
        local_initializers: None,
    };
    let mut result = Resolved::default();
    let mut aliases = HashMap::new();
    let mut owners = HashMap::new();
    for (index, part) in patch.modules.iter().enumerate() {
        check(cancel)?;
        let owner = ModuleRef::new(index);
        let module = &part.module;
        let mut has_local = false;
        for (ordinal, key) in part.cell_refs.iter().enumerate() {
            check(cancel)?;
            let row = Row::new(owner, ordinal);
            if installed(row).is_none() {
                continue;
            }
            has_local = true;
            result.permitted.try_reserve(1).map_err(|_| ALLOCATION)?;
            result.permitted.insert(row, Vec::new());
            if key.owner != module.identity && !patch.grants.is_empty() {
                aliases.try_reserve(1).map_err(|_| ALLOCATION)?;
                aliases.insert((&module.identity, key), row);
            }
        }
        if has_local {
            owners.try_reserve(1).map_err(|_| ALLOCATION)?;
            owners.insert(&module.identity, owner);
        }
        for (ordinal, cell) in module.statics.iter().enumerate() {
            check(cancel)?;
            let Some(permitted) = &cell.permitted else {
                continue;
            };
            let row = Row::new(owner, part.cell_refs.len() + ordinal);
            Rule::Type.require(
                cell.contract.supplier == module.identity
                    && cell.contract.visibility == Visibility::Private,
                "local static definition",
            )?;
            let scope = Scope::New(cell.initializer);
            graph
                .grants(scope, &module.identity, permitted, || {
                    authorized(row, permitted)
                })
                .map_err(|e| e.at(Record::Module(index)))?;
        }
    }
    for grant in &patch.grants {
        check(cancel)?;
        let row = grant.cell;
        let invalid = Rule::Type.invalid("grant must extend a defining installed local static");
        let part = patch.modules.get(row.owner.index()).ok_or(invalid)?;
        let key = part
            .cell_refs
            .get(row.index as usize)
            .filter(|key| key.owner == part.module.identity)
            .ok_or(invalid)?;
        let scope = Scope::Existing(installed(row).ok_or(invalid)?);
        Rule::Type.require(
            !grant.permitted.is_empty() && !result.additions.contains_key(&row),
            "duplicate or empty local static grant",
        )?;
        let additions = graph
            .grants(scope, &key.owner, &grant.permitted, || {
                authorized(row, &grant.permitted)
            })
            .map_err(|e| e.at(Record::Module(row.owner.index())))?;
        result.additions.try_reserve(1).map_err(|_| ALLOCATION)?;
        result.additions.insert(row, additions);
        for &id in &grant.permitted {
            check(cancel)?;
            push(result.permitted.get_mut(&row).ok_or(invalid)?, id)?;
            // Project only the relocated bodies of each alias, avoiding a
            // product of importing modules and grantees.
            let owner = patch.functions[id.index()].identity().module();
            if let Some(alias) = aliases.get(&(owner, key)) {
                push(result.permitted.get_mut(alias).ok_or(invalid)?, id)?;
            }
        }
    }
    if !owners.is_empty() {
        graph.inherit(&owners, installed, &mut result.permitted)?;
    }
    Ok(result)
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    New(FunctionRef),
    Existing(Installed<'a>),
}

struct Lexical<'a> {
    patch: &'a Patch,
    decoded: &'a [Vec<DecodedInstruction>],
    cancel: &'a CancellationToken,
    /// Built only for a child grant. None is unattached, Some([]) is a root.
    parents: Vec<Option<Vec<FunctionRef>>>,
    local_initializers: Option<HashSet<FunctionRef>>,
}

impl Lexical<'_> {
    /// Inherited grants follow ordinary replacements. Probe only the operands
    /// they use, without enumerating the installed grantees.
    fn inherit<'a>(
        &self,
        owners: &HashMap<&ModuleIdentity, ModuleRef>,
        installed: impl Fn(Row) -> Option<Installed<'a>>,
        permitted: &mut HashMap<Row, Vec<FunctionRef>>,
    ) -> Result<(), VerifyError> {
        for (index, function) in self.patch.functions.iter().enumerate() {
            check(self.cancel)?;
            let Function::Replace(body) = function else {
                continue;
            };
            let Some(&owner) = owners.get(body.identity.module()) else {
                continue;
            };
            let id = FunctionRef::new(index);
            for op in &self.decoded[index] {
                check(self.cancel)?;
                if op.opcode.is_static_access()
                    && let Operands::Index { index, .. } = op.operands
                {
                    let row = Row { owner, index };
                    if let Some(allowed) = permitted.get_mut(&row)
                        && allowed.last() != Some(&id)
                        && installed(row).is_some_and(|old| old.permitted.contains(&body.identity))
                    {
                        push(allowed, id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn grants(
        &mut self,
        scope: Scope<'_>,
        owner: &ModuleIdentity,
        permitted: &[FunctionRef],
        authorized: impl FnOnce() -> bool,
    ) -> Result<Vec<(ConcreteFunctionIdentity, Visibility)>, VerifyError> {
        let mut explicit = HashSet::new();
        explicit
            .try_reserve(permitted.len())
            .map_err(|_| ALLOCATION)?;
        let mut additions = Vec::new();
        let mut children = Vec::new();
        let mut witness = match scope {
            Scope::New(_) => None,
            Scope::Existing(old) => old.witness,
        };
        let mut needs_evidence = false;
        for &id in permitted {
            check(self.cancel)?;
            Rule::Type.require(explicit.insert(id), "duplicate local static grantee")?;
            let function = self
                .patch
                .functions
                .get(id.index())
                .ok_or(Rule::Type.invalid("local static grantee index"))?;
            let body = function
                .body()
                .ok_or(Rule::Type.invalid("local static grantee must supply a body"))?;
            Rule::Type.require(
                matches!(function, Function::Add(_))
                    || (matches!(scope, Scope::New(_)) && body.role == BodyRole::Ordinary),
                "only a new local static can grant a replacement",
            )?;
            match body.role {
                BodyRole::Ordinary => {
                    match (scope, witness) {
                        (Scope::Existing(_), Some(old)) => {
                            if !old.matches(body) {
                                // Only checked lexical evidence may extend
                                // an existing owner to a new named local.
                                let parent = &old.identity.declaration;
                                let child = &body.identity.declaration;
                                Rule::Type.require(
                                    parent != child && parent.contains(child),
                                    "local static named owner mismatch",
                                )?;
                                needs_evidence = true;
                            }
                        }
                        (Scope::Existing(_), None) => needs_evidence = true,
                        (Scope::New(_), Some(first)) => needs_evidence |= !first.matches(body),
                        (Scope::New(_), None) => {
                            // A stripped new cell starts in its defining
                            // module. An installed witness can itself have
                            // relocated placement under M4.
                            needs_evidence |= body.identity.module() != owner;
                            witness = Some(Witness {
                                identity: &body.identity,
                                access: body.access,
                            });
                        }
                    }
                    if matches!(scope, Scope::Existing(_)) {
                        push(&mut additions, (body.identity.clone(), body.access))?;
                    }
                }
                BodyRole::Initializer => {
                    if !matches!(scope, Scope::New(initializer) if initializer == id) {
                        needs_evidence = true;
                        Rule::Type.require(
                            self.defines_local(id)?,
                            "foreign local static initializer grant",
                        )?;
                    }
                    Rule::Type.require(
                        body.identity.module() == owner,
                        "foreign local static initializer grant",
                    )?;
                }
                BodyRole::Captured | BodyRole::Resume | BodyRole::Helper => {
                    push(&mut children, id)?
                }
            }
        }
        if let Scope::New(initializer) = scope {
            Rule::Type.require(
                explicit.contains(&initializer)
                    && self.patch.functions[initializer.index()]
                        .body()
                        .is_some_and(|b| b.role == BodyRole::Initializer),
                "missing local static initializer grant",
            )?;
            needs_evidence |= witness.is_none();
        }
        Rule::Type.require(
            !needs_evidence || authorized(),
            "unproved local static owner",
        )?;
        if !children.is_empty() {
            self.check_roots(scope, &explicit, children)?;
        }
        Ok(additions)
    }

    /// Only a cross-initializer grant needs this inverse lookup. M4
    /// validates the supplier and body role for every defining row.
    fn defines_local(&mut self, id: FunctionRef) -> Result<bool, VerifyError> {
        if let Some(initializers) = &self.local_initializers {
            return Ok(initializers.contains(&id));
        }
        let mut initializers = HashSet::new();
        for part in &self.patch.modules {
            for cell in &part.module.statics {
                check(self.cancel)?;
                if cell.permitted.is_some() {
                    initializers.try_reserve(1).map_err(|_| ALLOCATION)?;
                    initializers.insert(cell.initializer);
                }
            }
        }
        Ok(self.local_initializers.insert(initializers).contains(&id))
    }

    fn check_roots(
        &mut self,
        scope: Scope<'_>,
        explicit: &HashSet<FunctionRef>,
        mut pending: Vec<FunctionRef>,
    ) -> Result<(), VerifyError> {
        if self.parents.is_empty() {
            self.build_parents()?;
        }
        let mut visited = HashSet::new();
        while let Some(id) = pending.pop() {
            check(self.cancel)?;
            visited.try_reserve(1).map_err(|_| ALLOCATION)?;
            if !visited.insert(id) {
                continue;
            }
            let incoming = self.parents[id.index()]
                .as_ref()
                .ok_or(Rule::Type.invalid("unattached local static grantee"))?;
            if incoming.is_empty() {
                let inherited = matches!(
                    (scope, &self.patch.functions[id.index()]),
                    (Scope::Existing(old), Function::Replace(body)) if old.permitted.contains(&body.identity)
                );
                Rule::Type.require(
                    explicit.contains(&id) || inherited,
                    "ungranted lexical root of local static grantee",
                )?;
            }
            for &parent in incoming {
                check(self.cancel)?;
                push(&mut pending, parent)?;
            }
        }
        Ok(())
    }

    /// Visit from all supplied roots so a cycle cannot authorize itself. Keep
    /// every incoming lexical edge, including later edges to a shared child.
    fn build_parents(&mut self) -> Result<(), VerifyError> {
        self.parents
            .try_reserve_exact(self.patch.functions.len())
            .map_err(|_| ALLOCATION)?;
        let mut pending = Vec::new();
        for (index, function) in self.patch.functions.iter().enumerate() {
            check(self.cancel)?;
            if function
                .body()
                .is_some_and(|b| matches!(b.role, BodyRole::Ordinary | BodyRole::Initializer))
            {
                self.parents.push(Some(Vec::new()));
                push(&mut pending, FunctionRef::new(index))?;
            } else {
                self.parents.push(None);
            }
        }
        while let Some(id) = pending.pop() {
            check(self.cancel)?;
            for op in &self.decoded[id.index()] {
                check(self.cancel)?;
                let (target, role) = match (op.opcode, op.operands) {
                    (Opcode::MakeClosure, Operands::MakeClosure { target, .. }) => {
                        (target, BodyRole::Captured)
                    }
                    (Opcode::MakeFuture, Operands::MakeFuture { target, .. }) => {
                        (target, BodyRole::Resume)
                    }
                    (Opcode::CallHelper, Operands::CallDirect { target, .. }) => {
                        (target, BodyRole::Helper)
                    }
                    _ => continue,
                };
                let index = target as usize;
                if self
                    .patch
                    .functions
                    .get(index)
                    .and_then(Function::body)
                    .is_some_and(|b| b.role == role)
                {
                    if self.parents[index].is_none() {
                        push(&mut pending, FunctionRef::new(index))?;
                    }
                    // Each parent is scanned once. Repeated uses of a child
                    // within this body contribute just one incoming edge.
                    let incoming = self.parents[index].get_or_insert_with(Vec::new);
                    if incoming.last() != Some(&id) {
                        push(incoming, id)?;
                    }
                }
            }
        }
        Ok(())
    }
}
