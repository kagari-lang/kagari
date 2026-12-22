//! Close all definition and operand edges before decoding operations.

use super::{
    check, check_modules,
    graph::{Graph, valid_access},
    target,
};
use crate::{
    program::{
        CompactModule, CompactTarget, ModuleRef,
        contract::{BodyRole, Layout, Native, Row, ServiceRole, Shape, callable_symbol},
    },
    verify::{Rule, VerifyError},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::native_import::foundation::FoundationNative;
use kagari_types::{
    language::binding,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::collections::{HashMap, HashSet};

pub(super) fn verify(graph: &Graph<'_>, cancel: &CancellationToken) -> Result<(), VerifyError> {
    let mut cells = HashMap::new();
    check_modules(graph.program, cancel, |owner, module| {
        for (index, cell) in module.statics.iter().enumerate() {
            check(cancel)?;
            let row = Row::new(ModuleRef::new(owner), index);
            if graph.patch.is_some_and(|patch| patch.cells.contains(&row)) {
                continue;
            }
            let spec = &cell.contract;
            if spec.supplier == module.identity {
                Rule::Link.require(
                    cells
                        .insert((&spec.declaration, &cell.arguments), cell)
                        .is_none(),
                    "duplicate static definition",
                )?;
            }
        }
        Ok(())
    })?;
    check_modules(graph.program, cancel, |owner, module| {
        let tables = graph
            .patch
            .map_or(module.vtables.len(), |patch| patch.table_count(owner));
        operands(module, tables, cancel)?;
        // T1. Every use resolves an exact layout in its unique owner. Check
        // categories across new applications here. P3 covers installed ones.
        let mut categories = HashMap::new();
        for layout in &module.layouts {
            check(cancel)?;
            if !graph
                .patch
                .is_some_and(|patch| patch.layouts.contains(&layout.ty()))
            {
                if let Some(item) = layout.structure() {
                    categories
                        .try_reserve(1)
                        .map_err(|_| VerifyError::Limit("struct categories"))?;
                    Rule::Type.require(
                        *categories.entry(&item.declaration).or_insert(item.is_value)
                            == item.is_value,
                        "inconsistent struct category",
                    )?;
                }
                definition(graph, owner, layout, cancel)?;
            }
        }
        let mut seen = HashSet::new();
        for (index, slot) in module.statics.iter().enumerate() {
            check(cancel)?;
            let spec = &slot.contract;
            let key = (&spec.declaration, &slot.arguments);
            let row = Row::new(ModuleRef::new(owner), index);
            if graph.patch.is_some_and(|patch| patch.cells.contains(&row)) {
                // P4 has checked any extension. The initializer and defining
                // contract belong to the installation, outside this input.
                Rule::Link.require(
                    seen.insert(key)
                        && if slot.permitted.is_some() {
                            graph.visible(owner, graph.owner(&spec.supplier)?)
                        } else {
                            graph.access(owner, &spec.supplier, spec.visibility)
                        },
                    "installed static access",
                )?;
                continue;
            }
            let init = graph
                .program
                .functions
                .get(slot.initializer.index())
                .ok_or(Rule::Link.invalid("static initializer index"))?;
            Rule::Type.require(
                spec.declaration.module() == &spec.supplier
                    && valid_access(spec.visibility)
                    && !spec.name.is_empty()
                    && init.identity.module() == &spec.supplier
                    && init.role == BodyRole::Initializer
                    && init.signature.params.is_empty()
                    && init.signature.result == spec.ty
                    && seen.insert(key)
                    && graph.visible(owner, graph.owner(&spec.supplier)?),
                "static descriptor or initializer signature",
            )?;
            let defining = *cells
                .get(&key)
                .ok_or(Rule::Link.invalid("missing defining static descriptor"))?;
            Rule::Link.require(
                defining.contract == *spec && defining.initializer == slot.initializer,
                "imported static contract",
            )?;
            if let Some(allowed) = &slot.permitted {
                if graph.patch.is_some() {
                    // P4 checked the sole supplied grant, including its
                    // initializer. Alias rows are its importer-local subset.
                    continue;
                }
                let mut permitted = HashSet::new();
                let mut local = false;
                for &body in allowed {
                    check(cancel)?;
                    let target = graph
                        .program
                        .functions
                        .get(body.index())
                        .ok_or(Rule::Link.invalid("static permission index"))?;
                    local |= target.identity.module() == &module.identity;
                    Rule::Link.require(permitted.insert(body), "duplicate static permission")?;
                }
                Rule::Link.require(
                    local
                        && spec.visibility == Visibility::Private
                        && permitted.contains(&slot.initializer)
                        && defining.permitted.as_ref().is_some_and(|grant| {
                            grant.len() == permitted.len()
                                && grant.iter().all(|id| permitted.contains(id))
                        }),
                    "function-local static grant",
                )?;
            } else {
                Rule::Link.require(
                    defining.permitted.is_none()
                        && graph.access(owner, &spec.supplier, spec.visibility),
                    "static descriptor visibility",
                )?;
            }
        }
        for field in &module.host_fields {
            check(cancel)?;
            Rule::Link.require(
                !field.binding.is_empty()
                    && (field.read || field.write)
                    && graph.layout_access(&field.owner, owner)
                    && graph.service(&field.owner, ServiceRole::Host),
                "Host field binding, layout or rights",
            )?;
        }
        for (index, import) in module.native_imports.iter().enumerate() {
            check(cancel)?;
            let row = Row::new(ModuleRef::new(owner), index);
            if graph
                .patch
                .is_some_and(|patch| patch.imports.contains(&row))
            {
                continue;
            }
            let id = &import.instance.declaration;
            Rule::Link.require(
                import.instance.generated.is_none()
                    && callable_symbol(id)
                    && id.name().is_some_and(|name| !name.is_empty())
                    && graph.visible(owner, graph.owner(id.module())?)
                    && valid_access(import.access),
                "Native binding owner or access",
            )?;
            if let Some(FoundationNative::RangeBound(kind)) = FoundationNative::for_id(id) {
                range_bound(graph, module, import, kind)?;
            }
            if let Some(row) = import.result_adapter {
                let table = graph.table(owner, row)?;
                Rule::Link.require(
                    matches!(import.signature.result.kind(), TyKind::Trait(view) if view == &table.view),
                    "Native result adapter view",
                )?;
            }
            for &callback in &import.callbacks {
                check(cancel)?;
                if let CompactTarget::Function(id) = callback
                    && graph.program.functions.get(id.index()).is_some_and(|body| {
                        body.role == BodyRole::Helper && body.identity.module() == &module.identity
                    })
                {
                    continue;
                }
                target(graph, owner, callback)?;
            }
        }
        Ok(())
    })
}

fn operands(
    module: &CompactModule,
    tables: usize,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    if [
        module.structures.len(),
        module.enumerations.len(),
        module.statics.len(),
        tables,
        module.native_imports.len(),
        module.host_fields.len(),
    ]
    .into_iter()
    .any(|n| n > u16::MAX as usize)
    {
        return Err(VerifyError::Limit("module operand tables"));
    }
    for constant in &module.constants {
        check(cancel)?;
        Rule::Type.require(constant.is_canonical(), "constant payload")?;
    }
    let mut seen = HashSet::new();
    for ty in &module.structures {
        check(cancel)?;
        Rule::Link.require(
            matches!(ty.kind(), TyKind::Struct(_) | TyKind::ValueStruct(_)) && seen.insert(ty),
            "duplicate or inconsistent struct operand",
        )?;
    }
    for ty in &module.enumerations {
        check(cancel)?;
        Rule::Link.require(
            matches!(ty.kind(), TyKind::Enum(_)) && seen.insert(ty),
            "duplicate or inconsistent enum operand",
        )?;
    }
    Ok(())
}

fn definition(
    graph: &Graph<'_>,
    owner: usize,
    item: &Layout,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut seen = HashSet::new();
    match &item.shape {
        Shape::Structure(layout) => {
            Rule::Type.require(
                layout.declaration.kind() == Some(DefinitionKind::Struct),
                "struct declaration",
            )?;
            if layout.fields.len() > u16::MAX as usize {
                return Err(VerifyError::Limit("struct fields"));
            }
            for field in &layout.fields {
                check(cancel)?;
                Rule::Type.require(
                    !layout.is_value || !field.mutable,
                    "writable value struct field",
                )?;
                Rule::Type.require(
                    field.declaration.parent() == Some(&layout.declaration)
                        && field.declaration.kind() == Some(DefinitionKind::Field)
                        && field.declaration.name() == Some(&field.name)
                        && valid_access(field.visibility)
                        && !field.name.is_empty()
                        && seen.insert(field.name.as_str()),
                    "invalid or duplicate struct field",
                )?;
            }
        }
        Shape::Enumeration { layout, units } => {
            Rule::Type.require(
                layout.declaration.kind() == Some(DefinitionKind::Enum),
                "enum declaration",
            )?;
            if layout.variants.len() > u16::MAX as usize {
                return Err(VerifyError::Limit("enum variants"));
            }
            Rule::Type.require(layout.variants.len() == units.len(), "enum shape count")?;
            for (variant, &unit) in layout.variants.iter().zip(units) {
                check(cancel)?;
                let name = variant.declaration.name().unwrap_or_default();
                Rule::Type.require(
                    variant.declaration.parent() == Some(&layout.declaration)
                        && variant.declaration.kind() == Some(DefinitionKind::Variant)
                        && (!unit
                            || (variant.payload.is_empty() && variant.shape.labels().is_none()))
                        && !name.is_empty()
                        && seen.insert(name),
                    "invalid or duplicate enum variant",
                )?;
            }
        }
        Shape::Service { ty, binding, role } => {
            Rule::Link.require(
                !binding.symbol.is_empty()
                    && graph.visible(owner, graph.owner(&binding.owner)?)
                    && match (ty.kind(), role) {
                        (TyKind::Host(_), ServiceRole::Host) => true,
                        (
                            TyKind::NativeObject(item),
                            ServiceRole::Future | ServiceRole::Task | ServiceRole::Storage,
                        ) => item.arguments.len() == 1,
                        (TyKind::NativeObject(_), ServiceRole::Traced) => true,
                        _ => false,
                    },
                "service binding or role",
            )?;
        }
    }
    Ok(())
}

fn range_bound(
    graph: &Graph<'_>,
    module: &CompactModule,
    native: &Native,
    kind: RangeKind,
) -> Result<(), VerifyError> {
    let invalid = "RangeBound native contract";
    let ([item], [range, flag], TyKind::Enum(bound)) = (
        native.instance.arguments.as_slice(),
        native.signature.params.as_slice(),
        native.signature.result.kind(),
    ) else {
        return Err(Rule::Link.invalid(invalid));
    };
    let element = if kind == RangeKind::Full {
        &Ty::builtin(BuiltinType::Unit)
    } else {
        item
    };
    Rule::Link.require(
        native.instance.module() == &module.identity
            && native.callbacks.is_empty()
            && native.result_adapter.is_none()
            && native.receiver_access.is_none()
            && matches!(range.kind(), TyKind::Range(payload, actual) if *actual == kind && payload.as_ref() == element)
            && *flag == Ty::builtin(BuiltinType::Bool)
            && bound.declaration == binding::bound_declaration()
            && bound.single_argument() == Some(item),
        invalid,
    )?;
    let Some(layout) = graph
        .layout(&native.signature.result)
        .and_then(Layout::enumeration)
    else {
        return Err(Rule::Link.invalid(invalid));
    };
    Rule::Link.require(
        matches!(layout.variants.as_slice(), [included, excluded, absent]
        if included.payload.iter().eq([item]) && excluded.payload.iter().eq([item]) && absent.payload.is_empty()),
        invalid,
    )
}
