//! Edit admission for identifier and same-parent file renames.

mod imports;
mod patterns;

use super::{
    BindingRenames, RenamePlan, WorkspaceQueries, location_key, physical_span, spelling,
    target::{Scope, Target},
};
use crate::{
    file::FileQueries,
    ide::{
        highlight::occurrences::{Occurrences, Symbol},
        imports::conflicts::scope_has_name,
    },
    sites::generics::{self, GenericScopes},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::{
    identity::{FileId, FileSpan},
    source::SourceFile,
};
use kagari_syntax::{
    ast::{views::TypeView, visit::NodeRef},
    lexer::lex,
    token::TokenKind,
};
use kagari_types::{names::NameNamespace, scalar::BuiltinType, surface::builtin_type};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

type EditSet = BTreeMap<(FileId, usize, usize), FileSpan>;

impl WorkspaceQueries<'_> {
    /// Checks whether the basename of a renamed module is an identifier.
    pub fn valid_module_name(name: &str) -> bool {
        valid_identifier(name)
    }

    /// Plans a rename at the cursor. With no replacement name, runs the same
    /// provenance and editability checks for prepareRename.
    ///
    /// Returns no plan when the spelling is ambiguous, a file is read-only,
    /// or different importing selections would rewrite different source tokens.
    pub fn rename(
        &self,
        file: FileId,
        offset: usize,
        new_name: Option<&str>,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let Some(target) = self.select(file, offset, cancel)? else {
            return Ok(None);
        };
        if target.ambiguous_alias {
            return Ok(None);
        }
        if target.alias.is_none() {
            if let Symbol::Namespace(identity) = &target.symbol
                && self.owners.iter().any(|view| {
                    view.module_by_identity(identity)
                        .is_some_and(|module| module.source().inline_range().is_none())
                })
            {
                // External modules have a physical path tied to their name.
                return Ok(None);
            }
            if let Symbol::Declaration(DeclarationId::Definition(id)) = &target.symbol
                && !self.can_rename_member(id)
            {
                return Ok(None);
            }
        }
        let name = if target.alias.is_some() {
            let Some(name) = self
                .physical
                .file(file)
                .and_then(|doc| spelling(doc, target.selected))
            else {
                return Ok(None);
            };
            name
        } else {
            &target.name
        };
        self.rename_target(&target, name, new_name, editable, cancel)
    }

    // A single member edit cannot update a trait contract across implementations,
    // associated type bindings and projections. Inherent constants are independent.
    fn can_rename_member(&self, id: &DefinitionId) -> bool {
        let Some(parent) = id.parent() else {
            return true;
        };
        if !matches!(
            parent.kind(),
            Some(DefinitionKind::Trait | DefinitionKind::Impl)
        ) {
            return true;
        }
        match id.kind() {
            Some(DefinitionKind::Method | DefinitionKind::AssociatedType) => false,
            Some(DefinitionKind::Const) => self.owners.iter().all(|view| {
                let Some(module) = view.module_by_identity(parent.module()) else {
                    return false;
                };
                module
                    .declarations()
                    .impl_target(parent)
                    .is_some_and(|slot| module.items().impls[slot.index()].trait_ref.is_none())
            }),
            _ => true,
        }
    }

    /// Plans the source side of renaming a physical non-root module in place.
    /// The caller checks the old/new paths, including same-parent placement,
    /// destination availability and matching flat or nested layout.
    pub fn rename_module(
        &self,
        file: FileId,
        name: &str,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let mut module_target: Option<Target> = None;
        for view in self.consumers {
            cancel.check()?;
            let Some(module) = view.module(file) else {
                continue;
            };
            let Some(target) = Target::module(view, module.identity(), Span::default()) else {
                return Ok(None);
            };
            if module_target
                .as_ref()
                .is_some_and(|previous| !previous.same_declaration(&target))
            {
                return Ok(None);
            }
            module_target = Some(target);
        }
        let Some(target) = module_target else {
            return Ok(None);
        };
        self.rename_target(&target, &target.name, Some(name), editable, cancel)
    }

    // A hidden inherent constant also blocks trait fallback. Check each consumer's
    // own resolution, independently of which tokens it would edit.
    fn captures_trait_constant(
        &self,
        member: &DefinitionId,
        name: &str,
        reads: Option<&BTreeSet<FileId>>,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        for view in self.consumers {
            cancel.check()?;
            if view.module_by_identity(member.module()).is_none() {
                continue;
            }
            let check = |file| -> Result<bool, AnalysisError> {
                cancel.check()?;
                let Some(source) = self.physical.file(file) else {
                    return Ok(false);
                };
                for module in view.modules_for_file(file) {
                    cancel.check()?;
                    if source.revision() != module.source().revision()
                        || module.inherent_const_shadows_trait_read(member, name, cancel)?
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            };
            match reads {
                Some(files) => {
                    for &file in files {
                        if check(file)? {
                            return Ok(true);
                        }
                    }
                }
                None => {
                    for source in view.physical_sources().files() {
                        if check(source.id())? {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    fn rename_target(
        &self,
        target: &Target,
        name: &str,
        new_name: Option<&str>,
        editable: impl Fn(FileId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Option<RenamePlan>, AnalysisError> {
        let Some(origin) = target.alias.or(target.origin) else {
            return Ok(None);
        };
        if !editable(origin.file) {
            return Ok(None);
        }
        if new_name.is_some_and(|replacement| !valid_identifier(replacement)) {
            return Ok(None);
        }
        let replacement = new_name.filter(|&replacement| replacement != name);
        let ids = if let Some(new) = replacement
            && target.alias.is_none()
            && let Symbol::Declaration(DeclarationId::Definition(member)) = &target.symbol
            && member.kind() == Some(DefinitionKind::Const)
            && member.parent().and_then(DefinitionId::kind) == Some(DefinitionKind::Impl)
        {
            let candidates = match self.lexical {
                Some(index) => index.candidate_sets([name, new], self.physical, cancel)?,
                None => None,
            };
            let reads = candidates.as_ref().map(|[_, reads]| reads);
            if self.captures_trait_constant(member, new, reads, cancel)? {
                return Ok(None);
            }
            Some(match candidates {
                Some([edits, _]) => edits,
                None => {
                    // Unlike references through aliases, each edit must spell
                    // the old name verbatim. The read pass above stays unfiltered.
                    let mut edits = BTreeSet::new();
                    for file in self.physical.files() {
                        cancel.check()?;
                        if file.text().contains(name) {
                            edits.insert(file.id());
                        }
                    }
                    edits
                }
            })
        } else {
            self.candidates(&target.scope, name, cancel)?
        };
        let mut all = EditSet::new();
        let mut per_view = Vec::with_capacity(self.consumers.len());
        let mut rejected = false;
        for view in self.consumers {
            let mut edits = EditSet::new();
            let alias = target.alias_scope(view, cancel)?;
            if target.alias.is_some() && alias.is_none() {
                per_view.push((view, edits));
                continue;
            }
            let scope = alias.as_ref().unwrap_or(&target.scope);
            self.visit(
                view,
                target,
                scope,
                ids.as_ref(),
                cancel,
                |module, document, sites, symbol| {
                    if symbol.is_binding() {
                        let locals = BindingRenames::project(module, document, sites, cancel)?;
                        let Some(spans) = locals.plan(origin.range, replacement, cancel)? else {
                            rejected = true;
                            return Ok(());
                        };
                        for &span in spans {
                            cancel.check()?;
                            let site = physical_span(document, span);
                            edits.insert(location_key(site), site);
                        }
                        return Ok(());
                    }
                    let mut matches = EditSet::new();
                    for site in sites.sites() {
                        cancel.check()?;
                        if site.symbol == *symbol
                            && spelling(document, site.span) == Some(name)
                            && site.alias == target.alias
                        {
                            let location = physical_span(document, site.span);
                            if !editable(document.id())
                                || site.ambiguous_alias
                                || replacement.is_some_and(|replacement| {
                                    collides_with_declared(
                                        module,
                                        target,
                                        replacement,
                                        site.declaration,
                                    )
                                })
                            {
                                rejected = true;
                                break;
                            }
                            matches.insert(location_key(location), location);
                        }
                    }
                    if matches.is_empty() || rejected {
                        return Ok(());
                    }
                    for site in sites.sites() {
                        cancel.check()?;
                        let location = physical_span(document, site.span);
                        if matches.contains_key(&location_key(location))
                            && (site.symbol != *symbol || site.alias != target.alias)
                        {
                            // One identifier can name two bindings, e.g. a field shorthand.
                            rejected = true;
                            return Ok(());
                        }
                    }
                    if collides_with_syntax(
                        module,
                        document,
                        &matches,
                        symbol,
                        replacement,
                        cancel,
                    )? {
                        rejected = true;
                        return Ok(());
                    }
                    if let Some(replacement) = replacement
                        && collides_with_uses(
                            module,
                            target,
                            document,
                            &matches,
                            replacement,
                            cancel,
                        )?
                    {
                        rejected = true;
                        return Ok(());
                    }
                    edits.append(&mut matches);
                    Ok(())
                },
            )?;
            if rejected {
                return Ok(None);
            }
            if !edits.is_empty()
                && let Some(replacement) = replacement
                && imports::captures(view, scope, target, name, replacement, &edits, cancel)?
            {
                return Ok(None);
            }
            all.extend(edits.iter().map(|(key, site)| (*key, *site)));
            per_view.push((view, edits));
        }

        if all.is_empty()
            || per_view.iter().any(|(view, edits)| {
                all.iter().any(|(key, site)| {
                    view.physical_sources().file(site.file).is_some() && !edits.contains_key(key)
                })
            })
        {
            return Ok(None);
        }
        Ok(Some(RenamePlan {
            selected: target.selected,
            changes: all.into_values().collect(),
        }))
    }
}

fn valid_identifier(name: &str) -> bool {
    let tokens = lex(name);
    name != "_"
        && tokens.len() == 2
        && tokens[0].kind == TokenKind::Ident
        && tokens[0].span.end == name.len()
}

fn collides_with_declared(
    module: ModuleView<'_>,
    target: &Target,
    name: &str,
    declaration: bool,
) -> bool {
    // Explicit aliases are module bindings checked by the import walk.
    if target.alias.is_some() || !declaration {
        return false;
    }
    match &target.symbol {
        Symbol::Declaration(DeclarationId::Definition(id)) if !id.is_root() && id.parent().is_some_and(|parent| !parent.is_root()) => {
            module.declarations().iter().any(|other| other.name == name
                && matches!(&other.id, DeclarationId::Definition(other_id) if other_id.parent() == id.parent()))
        }
        _ => scope_has_name(module, name),
    }
}

// A lexical binding occupies Value only. A Type-only alias, including one
// for a unit struct, cannot reinterpret a bare pattern or a parameter.
fn value_taken(module: ModuleView<'_>, name: &str) -> bool {
    module
        .names()
        .items
        .candidates(name, NameNamespace::Value)
        .is_some()
}

impl<'a> BindingRenames<'a> {
    pub(crate) fn for_module(
        view: &ProjectView,
        module: ModuleView<'a>,
        document: &'a SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let sites = Occurrences::build(view, module, document, cancel)?;
        Self::project(module, document, &sites, cancel)
    }

    fn project(
        module: ModuleView<'a>,
        document: &'a SourceFile,
        sites: &Occurrences,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let mut declarations = BTreeMap::new();
        let mut uses = HashMap::<_, Vec<_>>::new();
        let mut identifiers = HashSet::new();
        let mut shared = HashSet::new();
        let mut owners = HashMap::new();
        for site in sites.sites() {
            cancel.check()?;
            if let Some(previous) = owners.insert(site.span.start, &site.symbol)
                && previous != &site.symbol
            {
                shared.insert(site.span.start);
            }
            let Symbol::Declaration(DeclarationId::Binding(id)) = &site.symbol else {
                continue;
            };
            if site.declaration {
                declarations.insert(site.span.start, (site.span, id.clone()));
            }
            uses.entry(id.clone()).or_default().push(site.span);
        }
        let syntax = module.syntax();
        for token in NodeRef::ModuleBody(syntax.body()).tokens() {
            cancel.check()?;
            if token.lexical_kind() == TokenKind::Ident
                && let Some(name) = spelling(document, token.span())
            {
                identifiers.insert(name);
            }
        }
        syntax.visit_owned(&mut |node| {
            if let Some(span) = shorthand(node) {
                shared.insert(span.start);
            }
            cancel.check().is_ok()
        });
        cancel.check()?;
        for site in sites.sites() {
            cancel.check()?;
            if shared.contains(&site.span.start)
                && let Symbol::Declaration(DeclarationId::Binding(id)) = &site.symbol
            {
                uses.remove(id);
            }
        }
        Ok(Self {
            file: FileQueries::new(module, cancel)?,
            document,
            declarations,
            uses,
            identifiers,
        })
    }

    /// The caller supplies the physical declaration in this exact view.
    pub(crate) fn plan(
        &self,
        origin: Span,
        replacement: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<&[Span]>, AnalysisError> {
        let Some((span, binding)) = self.declarations.get(&origin.start) else {
            return Ok(None);
        };
        let Some(sites) = self.uses.get(binding) else {
            return Ok(None);
        };
        if *span != origin {
            return Ok(None);
        }
        if let Some(name) = replacement {
            let Some(old) = spelling(self.document, origin) else {
                return Ok(None);
            };
            if value_taken(self.file.module, name)
                || patterns::removing_local(
                    &self.file,
                    old,
                    cancel,
                    &DeclarationId::Binding(binding.clone()),
                )?
            {
                return Ok(None);
            }
            // A new identifier absent from the whole source cannot
            // shadow a lexical name or collide with a sibling pattern.
            if self.identifiers.contains(name) {
                if self.group_collision(origin, name, cancel)? {
                    return Ok(None);
                }
                // A local cannot be a qualified member. Each projected
                // declaration and use already supplies the lookup offset.
                for span in sites {
                    cancel.check()?;
                    if self
                        .file
                        .bindings_in_scope(span.start, span.start)
                        .occupied
                        .contains(name)
                    {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(Some(sites))
    }

    fn group_collision(
        &self,
        origin: Span,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        // All parameters or pattern siblings are introduced together,
        // before they are visible to the ordinary scope check.
        let mut group = None;
        self.file.module.syntax().visit_owned(&mut |node| {
            let span = node.body_span();
            if group.is_some()
                || cancel.check().is_err()
                || span.start > origin.start
                || origin.end > span.end
            {
                return false;
            }
            if matches!(
                node,
                NodeRef::Pattern(_) | NodeRef::ParamList(_) | NodeRef::ClosureParamList(_)
            ) {
                group = Some(span);
                return false;
            }
            true
        });
        cancel.check()?;
        if let Some(group) = group {
            for (_, (span, _)) in self.declarations.range(group.start..group.end) {
                cancel.check()?;
                if spelling(self.document, *span) == Some(name) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

/// A named variant payload can have a field with no independent symbol.
fn shorthand(node: NodeRef<'_>) -> Option<Span> {
    match node {
        NodeRef::PatternField(field) if field.is_shorthand() => Some(field.name()?.body_span()),
        NodeRef::FieldInit(field) if field.is_shorthand() => Some(field.name()?.body_span()),
        _ => None,
    }
}

/// Match the whole path to an edit. A qualified type such as crate::Item
/// cannot resolve to a generic parameter or a builtin after the rename.
fn type_spelling(node: NodeRef<'_>, symbol: &Symbol) -> Option<Span> {
    let path = match node {
        // In Type::VALUE the receiver is itself a bare type. A
        // module qualifier does not use the generic environment.
        NodeRef::Path(_) if !matches!(symbol, Symbol::Namespace(_)) => {
            return Some(generics::receiver(node)?.body_span());
        }
        NodeRef::GenericParam(param) => return Some(param.name()?.body_span()),
        NodeRef::TraitRef(reference) => reference.path()?,
        NodeRef::Type(ty) => match ty.view() {
            TypeView::Named(path) => path,
            TypeView::Applied(applied) => applied.path()?,
            _ => return None,
        },
        _ => return None,
    };
    Some(path.body_span())
}

fn collides_with_syntax(
    module: ModuleView<'_>,
    document: &SourceFile,
    edits: &EditSet,
    symbol: &Symbol,
    replacement: Option<&str>,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let mut found = false;
    let builtin =
        matches!(replacement.and_then(builtin_type), Some(ty) if ty != BuiltinType::String);
    let mut scopes = GenericScopes::default();
    module.syntax().visit_owned(&mut |node| {
        if found || cancel.check().is_err() {
            return false;
        }
        let span = node.body_span();
        if edits
            .range((document.id(), span.start, 0)..(document.id(), span.end, 0))
            .next()
            .is_none()
        {
            return false;
        }
        if shorthand(node).is_some() {
            found = true;
            return false;
        }
        let Some(name) = replacement else {
            return true;
        };
        scopes.enter(node);
        if let Some(site) = type_spelling(node, symbol)
            && edits.contains_key(&(document.id(), site.start, site.end))
        {
            found = builtin || !matches!(scopes.binding(site.start, name, cancel), Ok(None));
        }
        !found
    });
    cancel.check()?;
    Ok(found)
}

fn collides_with_uses(
    module: ModuleView<'_>,
    target: &Target,
    document: &SourceFile,
    sites: &EditSet,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    // Qualification is based on source tokens so comments between the separator
    // and name do not make a qualified path look like a local binding.
    let syntax = module.syntax();
    let tokens = NodeRef::ModuleBody(syntax.body()).tokens();
    let mut previous = None;
    let queries = FileQueries::new(module, cancel)?;
    // Hoisted local functions and local statics have definition IDs, not BindingIds.
    let taken = match (&target.scope, &target.symbol) {
        (Scope::Local(_), Symbol::Declaration(id @ DeclarationId::Definition(_))) => {
            if patterns::removing_local(&queries, &target.name, cancel, id)? {
                return Ok(true);
            }
            value_taken(module, name)
        }
        _ => scope_has_name(module, name),
    };
    for token in tokens {
        cancel.check()?;
        let kind = token.lexical_kind();
        if matches!(
            kind,
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
        ) {
            continue;
        }
        let span = token.span();
        let location = physical_span(document, span);
        if sites.contains_key(&location_key(location))
            && !matches!(previous, Some(TokenKind::ColonColon | TokenKind::Dot))
        {
            let scope = queries.bindings_in_scope(span.start, span.start);
            let local = scope.occupied.contains(name)
                && !scope.visible.iter().any(|other| {
                    other.declaration.name == name
                        && Some(other.declaration.origin) == target.origin
                });
            if local || taken {
                // The name after a group brace can be just as qualified
                // as the one after ::. Check the binding introduced by a
                // use at its module, not the path segment as a bare use.
                if !module.names().imports.directives.iter().any(|directive| {
                    directive.root_span.is_some_and(|root| {
                        root.range.start <= span.start && span.end <= root.range.end
                    })
                }) {
                    return Ok(true);
                }
            }
        }
        previous = Some(kind);
    }
    Ok(false)
}
