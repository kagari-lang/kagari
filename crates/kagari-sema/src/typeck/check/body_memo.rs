//! Replays checked function facts, not the resolver or module-completion evidence.

use crate::{
    DiagnosticBuffer,
    db::{
        persistence::BodySession,
        semantic_cache::{BodyReuse, CachedBody, Fingerprint, SemanticHash},
    },
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::signatures::TypedFunction,
    typeck::{
        TypeIndexes,
        diagnostics::owner_item,
        queries::{self, ModuleAnswers, Reads},
        table::{BodyCheckResult, TypeTable, persistent},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::DefinitionKind,
    observe,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        expr::ExprKind,
        ids::{BodyOwner, FunctionId, HirOwner},
        item::function::{Function, FunctionKind},
        pattern::PatternKind,
        stmt::StmtKind,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::Diagnostic;
use kagari_types::ty::TyKind;
use postcard::take_from_bytes;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) struct BodyKey {
    pub(super) resident: Fingerprint,
    content: Fingerprint,
}

pub(super) struct BodyMemo<'a> {
    reuse: Option<BodyReuse<'a>>,
    enclosing: HashMap<BodyOwner, Option<Fingerprint>>,
    pending: Vec<(Fingerprint, CachedBody)>,
}

impl<'a> BodyMemo<'a> {
    pub(super) fn new(reuse: Option<BodyReuse<'a>>) -> Self {
        Self {
            reuse,
            enclosing: HashMap::default(),
            pending: Vec::new(),
        }
    }

    pub(super) fn session(&self, lowered: &LoweredModule) -> Option<(&'a BodySession, usize)> {
        let reuse = self.reuse?;
        let session = reuse.session()?;
        session
            .contains(lowered.source.module_identity().package())
            .then_some((session, reuse.batch_functions))
    }

    pub(super) fn retain(&mut self, owner: BodyOwner, hash: Fingerprint) {
        self.enclosing.insert(owner, Some(hash));
    }

    pub(super) fn key(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        names: &ResolvedNames,
        function: FunctionId,
        cancel: &CancellationToken,
    ) -> Result<Option<BodyKey>, Cancelled> {
        let Some(reuse) = self.reuse else {
            return Ok(None);
        };
        let Some(id) = declarations.definition(ResolvedName::Function(function)) else {
            return Ok(None);
        };
        let module = &lowered.module;
        let mut parent = function;
        while let FunctionKind::Local { block } = module.headers.functions[parent.index()].kind {
            cancel.check()?;
            let HirOwner::Body(BodyOwner::Function(enclosing)) = block.owner() else {
                // Initializer completion has additional cross-body dependencies.
                return Ok(None);
            };
            parent = enclosing;
        }
        let owner = BodyOwner::Function(parent);
        let hash = *self
            .enclosing
            .entry(owner)
            .or_insert_with(|| module.body_content_hash(owner));
        cancel.check()?;
        let Some(content) = hash else {
            return Ok(None);
        };
        Ok(Some(BodyKey {
            resident: reuse.key(id, content, names.body_definitions(owner), cancel)?,
            content,
        }))
    }

    pub(super) fn get(
        &self,
        key: Fingerprint,
        lowered: &LoweredModule,
        owner: BodyOwner,
    ) -> Option<Arc<CachedBody>> {
        let cached = self.reuse?.get(&key)?;
        if let Some(expected) = cached.diagnostic_geometry
            && diagnostic_geometry(lowered, owner, &cached.facts) != Some(expected)
        {
            return None;
        }
        Some(cached)
    }

    pub(super) fn record(
        &mut self,
        key: Fingerprint,
        lowered: &LoweredModule,
        owner: BodyOwner,
        table: &TypeTable,
        diagnostics: &[Diagnostic],
    ) {
        if !self.reuse.is_some_and(BodyReuse::resident) {
            return;
        }
        let Some(facts) = table.detached_body(owner) else {
            return;
        };
        // Unanchored diagnostics remain module-local. Do not drop them on a hit.
        if facts.diagnostics().len() != diagnostics.len() {
            return;
        }
        let diagnostic_geometry = if diagnostics.is_empty() {
            None
        } else {
            let site = lowered.module.item_site(owner_item(owner)).full;
            if diagnostics
                .iter()
                .filter_map(|d| d.span)
                .any(|span| span.start < site.start || span.end > site.end)
            {
                return;
            }
            let Some(geometry) = diagnostic_geometry(lowered, owner, &facts) else {
                return;
            };
            Some(geometry)
        };
        self.pending.push((
            key,
            CachedBody {
                facts,
                diagnostic_geometry,
            },
        ));
    }

    pub(super) fn publish(
        self,
        cancel: &CancellationToken,
    ) -> Result<HashMap<BodyOwner, Option<Fingerprint>>, Cancelled> {
        cancel.check()?;
        if let Some(reuse) = self.reuse {
            for (key, body) in self.pending {
                reuse.publish(key, body, cancel)?;
            }
        }
        Ok(self.enclosing)
    }

    #[cfg(test)]
    pub(super) fn count_hit(&self) {
        self.reuse.expect("body cache hit").count_hit();
    }
}

fn diagnostic_geometry(
    lowered: &LoweredModule,
    owner: BodyOwner,
    facts: &BodyCheckResult,
) -> Option<Fingerprint> {
    let header = lowered.module.item_site(owner_item(owner)).full;
    let text = lowered.source.text().get(header.start..header.end)?;
    let mut hash = SemanticHash::new("kagari sema diagnostic geometry v1");
    // Some diagnostics quote authored source. Equal geometry alone would not
    // preserve that payload; require the same bytes as well as anchor extents.
    hash.text(text);
    hash.number(facts.diagnostics().len());
    for diagnostic in facts.diagnostics() {
        for anchor in diagnostic.body_sites() {
            let site = anchor.site(&lowered.module, owner)?;
            if site.start < header.start || site.end > header.end {
                return None;
            }
            hash.number(site.start - header.start);
            hash.number(site.end - header.start);
        }
    }
    Some(hash.finish_digest())
}

pub(super) fn project_diagnostics(
    cached: &CachedBody,
    lowered: &LoweredModule,
    owner: BodyOwner,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for diagnostic in cached.facts.diagnostics() {
        cancel.check()?;
        diagnostics.push(diagnostic.project(&lowered.module, owner));
    }
    Ok(())
}

// Direct calls read the prepared local or imported signature. The existing
// ordered read list checks those answers, and the codec compares every target
// against fresh lexical resolution. Restrict both ends to types that cannot
// require a projection, conversion or bound proof. Annotations and pattern
// selection also depend on the workspace, even with only scalar expressions.
fn direct_key(
    lowered: &LoweredModule,
    owner: BodyOwner,
    content: Fingerprint,
    names: &ResolvedNames,
    indexes: TypeIndexes<'_>,
) -> Option<Fingerprint> {
    let module = &lowered.module;
    let BodyOwner::Function(slot) = owner else {
        return None;
    };
    // A parameter can newly hide a constructor even when the body never
    // reads its name. Such a function must report the fresh lexical error.
    if names.has_binding_conflicts(owner) {
        return None;
    }
    let block = module.block(module.function_body(slot)?);
    for statement in block.statements() {
        indexes.cancel.check().ok()?;
        match module.stmt(statement).kind {
            StmtKind::Expr(_) => {}
            StmtKind::Binding {
                pattern,
                ty: None,
                else_block: None,
                ..
            } if matches!(module.pattern(pattern).kind, PatternKind::Name { .. })
                && names.pattern_constructor(pattern).is_none() => {}
            _ => return None,
        }
    }
    let simple = |signature: &TypedFunction| {
        signature.bounds.values().all(Vec::is_empty)
            && signature
                .params
                .iter()
                .map(|p| &p.ty)
                .chain([&signature.return_type])
                .all(|ty| matches!(ty.kind(), TyKind::Builtin(_) | TyKind::Parameter(_)))
    };
    for (expr, _) in module.nodes.body_expression_sites(owner) {
        indexes.cancel.check().ok()?;
        match module.expr(expr).kind {
            ExprKind::Literal(_) => {}
            ExprKind::Name { .. } => match names.expr_resolution(expr)? {
                ResolvedName::Local(_) | ResolvedName::Param(_) | ResolvedName::Function(_) => {}
                ResolvedName::Definition(id) if id.kind()? == DefinitionKind::Function => {}
                _ => return None,
            },
            ExprKind::Call {
                callee,
                args,
                type_args: None,
            } => {
                let signature = match names.expr_resolution(callee)? {
                    ResolvedName::Function(id) => indexes.signatures.function(id)?,
                    ResolvedName::Definition(id) => {
                        &indexes.imported_functions.target(&id)?.signature
                    }
                    _ => return None,
                };
                if args.len() != signature.params.len() || !simple(signature) {
                    return None;
                }
            }
            // Operators and formatting can consult protocol candidates even
            // when the selected result and all arguments are scalars.
            _ => return None,
        }
    }
    let id = indexes
        .declarations
        .definition(ResolvedName::Function(slot))?;
    if !simple(indexes.signatures.function(slot)?) {
        return None;
    }
    let mut hash = SemanticHash::new("kagari sema direct body v1");
    hash.definition(id);
    hash.digest(&content);
    // The structural body excludes its own header. Include the resolved
    // contract, including parameter names and their order.
    hash.digest(&queries::function_answer(id, indexes)?);
    Some(hash.finish_digest())
}

// One trusted local generation is bound to its compiler and provider domain.
// Incomplete query families still require the full workspace and constant key.
// A miss leaves the type table alone.
pub(super) struct DiskBody<'a> {
    session: &'a BodySession,
    batch_functions: usize,
    key: Fingerprint,
    lowered: &'a LoweredModule,
    owner: BodyOwner,
}

impl<'a> DiskBody<'a> {
    pub(super) fn new(
        session: Option<(&'a BodySession, usize)>,
        key: Option<BodyKey>,
        lowered: &'a LoweredModule,
        function: &Function,
        names: &ResolvedNames,
        indexes: TypeIndexes<'_>,
    ) -> Option<Self> {
        let key = key?;
        let (session, batch_functions) = session?;
        if !persistent::eligible(function) {
            return None;
        }
        let owner = BodyOwner::Function(function.id);
        let key = direct_key(lowered, owner, key.content, names, indexes).unwrap_or(key.resident);
        Some(Self {
            session,
            batch_functions,
            key: session.scoped_key(lowered.source.module_identity().package(), key),
            lowered,
            owner,
        })
    }

    pub(super) fn restore(
        &self,
        answers: &ModuleAnswers<'_>,
        names: &ResolvedNames,
        table: &mut TypeTable,
    ) -> Result<bool, Cancelled> {
        let indexes = answers.inputs;
        let _stage = observe::span("sema.body_restore");
        let Some(bytes) = self.session.candidate(&self.key) else {
            return Ok(false);
        };
        observe::count("sema.disk_candidates", 1);
        let Ok((reads, bytes)) = take_from_bytes::<Reads>(bytes) else {
            return Ok(false);
        };
        if !reads.validate(answers)? {
            return Ok(false);
        }
        let cancel = indexes.cancel;
        let Some(facts) = persistent::decode(
            bytes,
            self.lowered,
            self.owner,
            names,
            indexes.declarations,
            indexes.aggregates,
            cancel,
        )?
        else {
            return Ok(false);
        };
        if !facts.is_valid()
            || !facts.diagnostics().is_empty()
            || !table.bind_body(
                self.lowered.module.nodes.arena(),
                self.owner,
                &Arc::new(facts),
                cancel,
            )?
        {
            return Ok(false);
        }
        self.session
            .promote(self.lowered.source.module_identity().package(), self.key);
        Ok(true)
    }

    pub(super) fn may_record(&self) -> bool {
        self.session.may_record(&self.key, self.batch_functions)
    }

    pub(super) fn save(
        &self,
        reads: Reads,
        table: &TypeTable,
        indexes: TypeIndexes<'_>,
    ) -> Result<(), Cancelled> {
        indexes.cancel.check()?;
        let _stage = observe::span("sema.body_save");
        let Some(body) = table.body(self.owner) else {
            return Ok(());
        };
        let Some(facts) = persistent::encode(
            body,
            self.lowered,
            self.owner,
            indexes.aggregates,
            indexes.cancel,
        )?
        else {
            return Ok(());
        };
        let Some(mut bytes) = persistent::encode_part(&reads, facts.len()) else {
            return Ok(());
        };
        bytes.extend_from_slice(&facts);
        observe::count("sema.encodable_bodies", 1);
        self.session.record(
            self.lowered.source.module_identity().package(),
            self.key,
            bytes,
        );
        Ok(())
    }
}
