//! Closed directories and per-module access. A transitive dependency provides
//! reachability only. Each operand needs an edge from its own module.

use super::{check, check_modules};
use crate::{
    program::{
        CompactProgram,
        contract::{BodyRole, Layout, Row, ServiceRole, Shape, Table, View, permits},
    },
    verify::{Record, Rule, VerifyError},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::decode_limits::{MAX_FUNCTIONS, MAX_INSTRUCTIONS, MAX_MODULES, MAX_TABLE_RECORDS};
use kagari_types::{
    range::RangeKind,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

pub(crate) struct Graph<'a> {
    pub(crate) program: &'a CompactProgram,
    owners: HashMap<&'a ModuleIdentity, usize>,
    imports: Vec<HashSet<usize>>,
    pub(super) layouts: HashMap<Ty, &'a Layout>,
    pub(super) views: HashMap<&'a NominalTy, &'a View>,
    pub(super) ancestry: HashMap<&'a NominalTy, Vec<&'a NominalTy>>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        check(cancel)?;
        let count = program.modules.len();
        if count > MAX_MODULES || program.functions.len() > MAX_FUNCTIONS {
            return Err(VerifyError::Limit("compact directories"));
        }
        Rule::Type.require(program.root.index() < count, "root module index")?;
        let mut graph = Self {
            program,
            owners: HashMap::new(),
            imports: vec![HashSet::new(); count],
            layouts: HashMap::new(),
            views: HashMap::new(),
            ancestry: HashMap::new(),
        };
        check_modules(program, cancel, |index, module| {
            Rule::Type.require(
                !module.identity.package().as_str().is_empty()
                    && !module.identity.segments().any(str::is_empty)
                    && graph.owners.insert(&module.identity, index).is_none(),
                "duplicate or invalid module identity",
            )?;
            for dep in &module.dependencies {
                check(cancel)?;
                Rule::Link.require(
                    dep.index() < count && graph.imports[index].insert(dep.index()),
                    "duplicate or out-of-range module dependency",
                )?;
            }
            for layout in &module.layouts {
                check(cancel)?;
                Rule::Link.require(
                    layout
                        .declaration()
                        .is_some_and(|id| id.module() == &module.identity)
                        && valid_access(layout.access)
                        && graph.layouts.insert(layout.ty(), layout).is_none(),
                    "duplicate or misplaced layout definition",
                )?;
            }
            for view in &module.interfaces {
                check(cancel)?;
                Rule::Link.require(
                    view.interface.declaration.module() == &module.identity
                        && valid_access(view.access)
                        && graph.views.insert(&view.interface, view).is_none(),
                    "duplicate or misplaced interface definition",
                )?;
            }
            Ok(())
        })?;
        let mut seen = HashSet::new();
        let mut pending = vec![program.root.index()];
        while let Some(module) = pending.pop() {
            check(cancel)?;
            if seen.insert(module) {
                pending.extend(&graph.imports[module]);
            }
        }
        if let Some(index) = (0..count).find(|i| !seen.contains(i)) {
            return Err(Rule::Link
                .invalid("unreachable compact module")
                .at(Record::Module(index)));
        }
        graph.validate_types(cancel)?;
        Ok(graph)
    }

    pub(crate) fn owner(&self, id: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.owners
            .get(id)
            .copied()
            .ok_or(Rule::Link.invalid("unknown module owner"))
    }

    pub(crate) fn visible(&self, caller: usize, owner: usize) -> bool {
        caller == owner || self.imports[caller].contains(&owner)
    }

    pub(crate) fn access(&self, caller: usize, owner: &ModuleIdentity, access: Visibility) -> bool {
        self.owners.get(owner).is_some_and(|&index| {
            self.visible(caller, index)
                && permits(
                    access,
                    &self.program.modules[index],
                    &self.program.modules[caller],
                )
        })
    }

    pub(crate) fn service(&self, ty: &Ty, role: ServiceRole) -> bool {
        self.layouts.get(ty).is_some_and(
            |def| matches!(&def.shape, Shape::Service { role: actual, .. } if *actual == role),
        )
    }

    pub(crate) fn layout_access(&self, ty: &Ty, caller: usize) -> bool {
        self.layouts.get(ty).is_some_and(|def| {
            def.declaration()
                .is_some_and(|id| self.access(caller, id.module(), def.access))
        })
    }

    pub(super) fn table(&self, caller: usize, row: Row) -> Result<&'a Table, VerifyError> {
        let module = self
            .program
            .modules
            .get(row.owner.index())
            .ok_or(Rule::Link.invalid("table owner"))?;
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

    pub(crate) fn ancestry(&self, view: &NominalTy) -> Result<&[&'a NominalTy], VerifyError> {
        self.ancestry
            .get(view)
            .map(Vec::as_slice)
            .ok_or(Rule::Link.invalid("unknown interface"))
    }

    fn validate_types(&self, cancel: &CancellationToken) -> Result<(), VerifyError> {
        let mut work = Work::new(cancel);
        let mut seen = vec![HashSet::new(); self.program.modules.len()];
        let mut pending = Vec::new();
        let mut validate = |caller: usize, pending: &mut Vec<Ty>| {
            while let Some(ty) = pending.pop() {
                work.charge(1)?;
                if seen[caller].insert(ty.clone()) {
                    self.validate_type(&ty, caller)?;
                    ty.for_each_child(|item| pending.push(item.clone()));
                }
            }
            Ok::<_, VerifyError>(())
        };
        let mut identities = HashSet::new();
        let mut words = MAX_INSTRUCTIONS;
        for (index, body) in self.program.functions.iter().enumerate() {
            check(cancel)?;
            let at = |error: VerifyError| error.at(Record::Function(index));
            let owner = self.owner(body.identity.module()).map_err(at)?;
            let name = &body.identity.declaration;
            Rule::Type
                .require(
                    body.identity.generated.is_none()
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
            words = words
                .checked_sub(body.words.len())
                .ok_or(VerifyError::Limit("instruction words"))?;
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
            validate(owner, &mut pending).map_err(at)?;
        }
        check_modules(self.program, cancel, |owner, module| {
            module.visit_types(&mut |ty| pending.push(ty.clone()));
            validate(owner, &mut pending)
        })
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

/// Bound total work on shared dependency edges independently of their depth.
pub(super) struct Work<'a> {
    cancel: &'a CancellationToken,
    remaining: usize,
}

impl<'a> Work<'a> {
    pub(super) fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            remaining: MAX_TABLE_RECORDS * 16,
        }
    }

    pub(super) fn charge(&mut self, count: usize) -> Result<(), VerifyError> {
        check(self.cancel)?;
        self.remaining = self
            .remaining
            .checked_sub(count)
            .ok_or(VerifyError::Limit("compact graph work"))?;
        Ok(())
    }
}
