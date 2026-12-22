//! Closed directories and per-module access. A transitive dependency provides
//! reachability only. Each operand needs an edge from its own module.

use super::{check, check_modules};
use crate::{
    patch::{Operands, Reference},
    program::{
        CompactProgram, CompactVTable, ModuleRef,
        contract::{
            BodyRole, Layout, Row, ServiceRole, Shape, Table, View, callable_symbol, permits,
        },
    },
    verify::{Record, Rule, VerifyError},
};
use indexmap::IndexSet;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::decode_limits::MAX_NESTED_RECORDS;
use kagari_types::{
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

pub(crate) struct Graph<'a> {
    pub(crate) program: &'a CompactProgram,
    pub(crate) patch: Option<&'a Operands<'a>>,
    /// Installed ordinary contracts follow the supplied body directory in P3.
    pub(super) references: &'a [Reference],
    owners: HashMap<&'a ModuleIdentity, usize>,
    imports: Vec<HashSet<usize>>,
    body_owners: Vec<usize>,
    layouts: HashMap<Ty, Row>,
    pub(super) views: HashMap<&'a NominalTy, &'a View>,
    pub(super) ancestry: HashMap<&'a NominalTy, IndexSet<&'a NominalTy>>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        patch: Option<(&'a [Reference], &'a Operands<'a>)>,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        check(cancel)?;
        let count = program.modules.len();
        let (references, patch) = match patch {
            Some((references, facts)) => (references, Some(facts)),
            None => (&[][..], None),
        };
        if u32::try_from(count).is_err()
            || program
                .functions
                .len()
                .checked_add(references.len())
                .is_none_or(|n| u32::try_from(n).is_err())
        {
            return Err(VerifyError::Limit("32-bit compact directories"));
        }
        if patch.is_none() {
            Rule::Type.require(program.root.index() < count, "root module index")?;
        }
        let mut graph = Self {
            program,
            patch,
            references,
            owners: HashMap::new(),
            imports: if patch.is_none() {
                vec![HashSet::new(); count]
            } else {
                Vec::new()
            },
            body_owners: Vec::new(),
            layouts: HashMap::new(),
            views: HashMap::new(),
            ancestry: HashMap::new(),
        };
        let mut type_sizes = HashMap::new();
        check_modules(program, cancel, |index, module| {
            Rule::Type.require(
                !module.identity.package().as_str().is_empty()
                    && !module.identity.segments().any(str::is_empty)
                    && graph.owners.insert(&module.identity, index).is_none(),
                "duplicate or invalid module identity",
            )?;
            if graph.patch.is_none() {
                for dep in &module.dependencies {
                    check(cancel)?;
                    Rule::Link.require(
                        dep.index() < count && graph.imports[index].insert(dep.index()),
                        "duplicate or out-of-range module dependency",
                    )?;
                }
            }
            if module.layouts.len() > u32::MAX as usize {
                return Err(VerifyError::Limit("module layout definition indices"));
            }
            for (ordinal, layout) in module.layouts.iter().enumerate() {
                check(cancel)?;
                let ty = layout.ty();
                validate_size(&ty, &mut type_sizes, cancel)?;
                Rule::Link.require(
                    layout
                        .declaration()
                        .is_some_and(|id| id.module() == &module.identity)
                        && valid_access(layout.access)
                        && graph
                            .layouts
                            .insert(ty, Row::new(ModuleRef::new(index), ordinal))
                            .is_none(),
                    "duplicate or misplaced layout definition",
                )?;
            }
            for view in &module.interfaces {
                check(cancel)?;
                validate_size(
                    &Ty::interface(view.interface.clone()),
                    &mut type_sizes,
                    cancel,
                )?;
                Rule::Link.require(
                    view.interface.declaration.module() == &module.identity
                        && valid_access(view.access)
                        && graph.views.insert(&view.interface, view).is_none(),
                    "duplicate or misplaced interface definition",
                )?;
            }
            Ok(())
        })?;
        // P3 cannot change the installed root or dependency graph. Its
        // scoped operand directory may have several unrelated importers.
        if graph.patch.is_none() {
            graph.check_reachability(cancel)?;
        }
        graph.validate_types(&mut type_sizes, cancel)?;
        Ok(graph)
    }

    fn check_reachability(&self, cancel: &CancellationToken) -> Result<(), VerifyError> {
        let mut seen = HashSet::new();
        let mut pending = vec![self.program.root.index()];
        while let Some(module) = pending.pop() {
            check(cancel)?;
            if seen.insert(module) {
                pending.extend(&self.imports[module]);
            }
        }
        if let Some(index) = (0..self.imports.len()).find(|i| !seen.contains(i)) {
            return Err(Rule::Link
                .invalid("unreachable compact module")
                .at(Record::Module(index)));
        }
        Ok(())
    }

    pub(crate) fn owner(&self, id: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.owners
            .get(id)
            .copied()
            .ok_or(Rule::Link.invalid("unknown module owner"))
    }

    pub(crate) fn visible(&self, caller: usize, owner: usize) -> bool {
        if caller == owner {
            return owner < self.program.modules.len();
        }
        if let Some(patch) = self.patch {
            // Selection ordinals belong only to the supplied P3 prefix.
            // Suppliers appended during ABI resolution have no ordinal there.
            if owner < patch.selected.len()
                && patch
                    .selected
                    .get(caller)
                    .is_some_and(|deps| deps.binary_search_by_key(&owner, |id| id.index()).is_ok())
            {
                return true;
            }
            return self.program.modules.get(owner).is_some_and(|module| {
                patch
                    .imports_by_owner
                    .get(caller)
                    .is_some_and(|deps| deps.contains(&module.identity))
            });
        }
        self.imports[caller].contains(&owner)
    }

    pub(crate) fn body_owner(&self, index: usize) -> usize {
        self.body_owners[index]
    }

    /// Check visibility policy when the caller already resolved a direct edge.
    pub(super) fn permits(&self, caller: usize, owner: usize, access: Visibility) -> bool {
        permits(
            access,
            &self.program.modules[owner],
            &self.program.modules[caller],
        )
    }

    pub(crate) fn access(&self, caller: usize, owner: &ModuleIdentity, access: Visibility) -> bool {
        self.owners.get(owner).is_some_and(|&index| {
            self.visible(caller, index) && self.permits(caller, index, access)
        })
    }

    pub(crate) fn service(&self, ty: &Ty, role: ServiceRole) -> bool {
        self.layout(ty).is_some_and(
            |def| matches!(&def.shape, Shape::Service { role: actual, .. } if *actual == role),
        )
    }

    pub(crate) fn layout_access(&self, ty: &Ty, caller: usize) -> bool {
        self.visible_layout(ty, caller).is_some()
    }

    pub(crate) fn visible_layout(&self, ty: &Ty, caller: usize) -> Option<&'a Layout> {
        let row = *self.layouts.get(ty)?;
        let def = self.program.layout_definition(row)?;
        let owner = row.owner.index();
        (self.visible(caller, owner)
            && permits(
                def.access,
                &self.program.modules[owner],
                &self.program.modules[caller],
            ))
        .then_some(def)
    }

    pub(crate) fn layout(&self, ty: &Ty) -> Option<&'a Layout> {
        self.program.layout_definition(*self.layouts.get(ty)?)
    }

    pub(crate) fn view(&self, ty: &NominalTy) -> Option<&'a View> {
        self.views.get(ty).copied()
    }

    pub(crate) fn into_layouts(self) -> HashMap<Ty, Row> {
        self.layouts
    }

    pub(super) fn table(&self, caller: usize, row: Row) -> Result<&'a Table, VerifyError> {
        let module = self
            .program
            .modules
            .get(row.owner.index())
            .ok_or(Rule::Link.invalid("table owner"))?;
        // A P3 parent or adapter may refer to a local rowRef. Resolution
        // has already made its target a single physical definition.
        let (module, row) = match module.vtables.get(row.index as usize) {
            Some(CompactVTable::Alias(target)) if self.patch.is_some() => {
                let supplier = self
                    .program
                    .modules
                    .get(target.owner.index())
                    .ok_or(Rule::Link.invalid("table supplier"))?;
                (supplier, *target)
            }
            _ => (module, row),
        };
        let table = module
            .vtables
            .get(row.index as usize)
            .and_then(|entry| entry.definition())
            .ok_or(Rule::Link.invalid("expected dispatch definition"))?;
        Rule::Link.require(
            self.access(caller, &module.identity, table.access),
            "dispatch definition access",
        )?;
        Ok(table)
    }

    pub(crate) fn ancestry(
        &self,
        view: &NominalTy,
    ) -> Result<&IndexSet<&'a NominalTy>, VerifyError> {
        self.ancestry
            .get(view)
            .ok_or(Rule::Link.invalid("unknown interface"))
    }

    fn validate_types(
        &mut self,
        type_sizes: &mut HashMap<Ty, usize>,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        let mut seen = vec![HashSet::new(); self.program.modules.len()];
        let mut pending = Vec::new();
        let validate = |caller: usize,
                        pending: &mut Vec<Ty>,
                        type_sizes: &mut HashMap<Ty, usize>,
                        checked: &mut HashSet<Ty>| {
            while let Some(ty) = pending.pop() {
                check(cancel)?;
                validate_size(&ty, type_sizes, cancel)?;
                if checked.insert(ty.clone()) {
                    self.validate_type(&ty, caller)?;
                    ty.for_each_child(|item| pending.push(item.clone()));
                }
            }
            Ok::<_, VerifyError>(())
        };
        let mut identities = HashSet::new();
        let mut body_owners = Vec::new();
        body_owners
            .try_reserve_exact(self.program.functions.len())
            .map_err(|_| VerifyError::Limit("body owner allocation"))?;
        for (index, body) in self.program.functions.iter().enumerate() {
            check(cancel)?;
            let at = |error: VerifyError| error.at(Record::Function(index));
            let owner = self.owner(body.identity.module()).map_err(at)?;
            body_owners.push(owner);
            let name = &body.identity.declaration;
            for argument in &body.identity.arguments {
                check(cancel)?;
                validate_size(argument, type_sizes, cancel).map_err(at)?;
            }
            Rule::Type
                .require(
                    body.identity.generated.is_none()
                        && callable_symbol(name)
                        && name.name().is_some_and(|s| !s.is_empty())
                        && identities.insert(&body.identity),
                    "duplicate or invalid concrete body key",
                )
                .map_err(at)?;
            Rule::Type
                .require(
                    valid_access(body.access)
                        && (body.role == BodyRole::Ordinary || body.access == Visibility::Private),
                    "nonordinary body visibility",
                )
                .map_err(at)?;
            Rule::Type
                .require(!body.words.is_empty(), "empty compact body")
                .map_err(at)?;
            for slot in body.refs.iter().chain(&body.scalars) {
                check(cancel)?;
                Rule::Root
                    .require(
                        !slot.semantic_type().is_never(),
                        "Never has no materialized local",
                    )
                    .map_err(at)?;
            }
            body.visit_types(&mut |ty| pending.push(ty.clone()));
            validate(owner, &mut pending, type_sizes, &mut seen[owner]).map_err(at)?;
        }
        check_modules(self.program, cancel, |owner, module| {
            module.visit_non_view_types(&mut |ty| pending.push(ty.clone()));
            validate(owner, &mut pending, type_sizes, &mut seen[owner])?;
            for view in &module.interfaces {
                check(cancel)?;
                let id = &view.interface;
                if self.patch.is_some_and(|patch| patch.views.contains(id)) {
                    // Scope copied the exact installed contract and its dependencies.
                    continue;
                }
                let mut applied = HashSet::new();
                let checked = if self
                    .patch
                    .is_some_and(|patch| patch.approved_views.contains(id))
                {
                    // P4: the defining row checks the whole applied type under
                    // its own dependencies.
                    // Reuse only these substitutions and only inside this view.
                    for ty in id.arguments.iter().chain(id.associated_types.values()) {
                        check(cancel)?;
                        applied
                            .try_reserve(1)
                            .map_err(|_| VerifyError::Limit("view substitutions"))?;
                        applied.insert(ty.clone());
                    }
                    &mut applied
                } else {
                    &mut seen[owner]
                };
                view.visit_types(&mut |ty| pending.push(ty.clone()));
                validate(owner, &mut pending, type_sizes, checked)?;
            }
            Ok(())
        })?;
        self.body_owners = body_owners;
        Ok(())
    }

    pub(crate) fn validate_type(&self, ty: &Ty, caller: usize) -> Result<(), VerifyError> {
        Rule::Type.require(ty.is_concrete(), "open compact type")?;
        let id = match ty.kind() {
            TyKind::Builtin(_) | TyKind::Tuple(_) | TyKind::Array(_) | TyKind::Function { .. } => {
                return Ok(());
            }
            TyKind::Range(item, kind) => {
                return Rule::Type.require(
                    match kind {
                        RangeKind::Full => {
                            matches!(item.kind(), TyKind::Builtin(BuiltinType::Unit))
                        }
                        _ => {
                            matches!(item.kind(), TyKind::Builtin(b) if b.integer_layout().is_some())
                        }
                    },
                    "compact range element",
                );
            }
            TyKind::Trait(item) => {
                Rule::Type.require(
                    self.views.contains_key(item),
                    "missing closed interface view",
                )?;
                &item.declaration
            }
            TyKind::Host(item)
            | TyKind::Enum(item)
            | TyKind::Struct(item)
            | TyKind::ValueStruct(item)
            | TyKind::NativeObject(item) => {
                Rule::Type.require(
                    item.associated_types.is_empty() && self.layouts.contains_key(ty),
                    "missing closed layout",
                )?;
                &item.declaration
            }
            _ => return Err(Rule::Type.invalid("non-executable type")),
        };
        Rule::Type.require(
            id.name().is_some_and(|name| !name.is_empty())
                && self.visible(caller, self.owner(id.module())?),
            "undeclared type dependency",
        )
    }
}

pub(super) fn valid_access(access: Visibility) -> bool {
    access != Visibility::PublicSuper
}

/// Check the expanded size without expanding shared type subtrees. As with
/// the file's postorder dictionary, repeated edges each count toward a root.
fn validate_size(
    ty: &Ty,
    sizes: &mut HashMap<Ty, usize>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    if sizes.contains_key(ty) {
        return Ok(());
    }
    let mut pending = vec![(ty, false)];
    while let Some((current, post)) = pending.pop() {
        check(cancel)?;
        if sizes.contains_key(current) {
            continue;
        }
        let full_range = matches!(current.kind(), TyKind::Range(_, RangeKind::Full));
        if !post && !full_range {
            pending.push((current, true));
            let mut too_wide = false;
            current.for_each_child(|child| {
                if !sizes.contains_key(child) {
                    if pending.len() >= MAX_NESTED_RECORDS {
                        too_wide = true;
                    } else {
                        pending.push((child, false));
                    }
                }
            });
            if too_wide {
                return Err(VerifyError::Limit("expanded type"));
            }
        } else {
            let mut nodes = 1usize;
            if !full_range {
                current.for_each_child(|child| nodes = nodes.saturating_add(sizes[child]));
            }
            if nodes > MAX_NESTED_RECORDS {
                return Err(VerifyError::Limit("expanded type"));
            }
            sizes.insert(current.clone(), nodes);
        }
    }
    Ok(())
}
