//! Source eligibility for Native declarations. This grants no executable authority:
//! the executable owner checks the binding, full ABI and provider evidence independently.

use crate::{
    aggregates::CatalogView, declarations::Declarations, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_hir::hir::item::{Item, Module, function::FunctionKind};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::{Protocol, binding, constructors::language_type},
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};

pub(crate) fn invalid(name: &str) -> Diagnostic {
    Diagnostic::error(DiagnosticKind::InvalidNativeSignature {
        function: name.into(),
        binding: "closed Native declaration without generic parameters or implicit Self".into(),
    })
}

pub(crate) fn storage_arity(id: &DefinitionId) -> Option<usize> {
    if language_type(id, "kagari-core", "future", "Future")
        || language_type(id, "kagari-core", "task", "Task")
        || language_type(id, "kagari-alloc", "buffer", "Buffer")
    {
        Some(1)
    } else if language_type(id, "kagari-core", "task", "TaskScope") {
        Some(0)
    } else {
        None
    }
}

pub(crate) fn check(
    module: &Module,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    function: &TypedFunction,
) -> Option<Diagnostic> {
    let header = &module.headers.functions[function.id.index()];
    let name = module.item_site(Item::Function(function.id)).name_or_full();
    let reject = |span| Some(invalid(&function.name).with_span(span));
    if matches!(header.kind, FunctionKind::TraitMethod(_)) {
        // Even a static trait default with no written parameters inherits Self.
        return reject(name);
    }
    let id = declarations.definition(ResolvedName::Function(function.id))?;
    if let Some(valid) = foundation(id, function, catalog) {
        return if valid { None } else { reject(name) };
    }
    if let Some(first) = header.generic_params.first() {
        return reject(module.generic_parameter_site(*first).full);
    }
    let closed = |ty: &Ty| catalog.normalize_type(ty).is_concrete();
    if !function.generic_params.is_empty() {
        return reject(name);
    }
    if matches!(header.kind, FunctionKind::ImplMethod(_)) {
        if let Some(method) = catalog.inherent_method_by_id(id) {
            if !closed(&method.owner) {
                return reject(name);
            }
        } else if let Some(owner) = id
            .parent()
            .and_then(|id| catalog.implementation_signature(id))
            && (!owner.generic_params.is_empty()
                || !closed(&owner.for_type)
                || !closed(&Ty::interface(owner.trait_type.clone())))
        {
            return reject(name);
        }
    }
    for (param, source) in function.params.iter().zip(&header.params) {
        if !closed(&param.ty) {
            return reject(module.type_ref_span(source.ty));
        }
    }
    if !closed(&function.return_type) {
        return reject(
            header
                .return_type
                .map_or(name, |ty| module.type_ref_span(ty)),
        );
    }
    if function.bounds.iter().any(|(ty, constraints)| {
        !closed(ty)
            || constraints
                .iter()
                .any(|ty| !closed(&Ty::interface(ty.clone())))
    }) {
        return reject(name);
    }
    None
}

/// `None` is an ordinary declaration; an incorrect reserved slot cannot fall
/// back to ordinary eligibility, even if its replacement signature is closed.
fn foundation(
    id: &DefinitionId,
    function: &TypedFunction,
    catalog: &CatalogView<'_>,
) -> Option<bool> {
    let module = id.module();
    if module.path_len() != 1 || id.occurrence() != Some(0) {
        return None;
    }
    let owner = (module.package().as_str(), module.segment(0)?);
    let name = id.name()?;
    let (binder, arity) = match (id.kind()?, id.depth()) {
        (DefinitionKind::Function, 1) => match (owner, name) {
            (("kagari-core", "ops"), _) | (("kagari-core", "array"), "from_fn") => (id, 1),
            (("kagari-core", "task"), "join") => (id, 2),
            (("kagari-core", "task"), "try_join") => (id, 3),
            _ => return None,
        },
        (DefinitionKind::Method, 2) => {
            let parent = id.parent()?;
            if parent.kind() != Some(DefinitionKind::Impl) || parent.name() != Some("") {
                return None;
            }
            match (owner, parent.occurrence()?, name) {
                (("kagari-core", "task"), 0, "spawn") => (id, 1),
                (("kagari-core", "task"), 1, "cancel")
                | (
                    ("kagari-core", "array"),
                    0,
                    "len" | "fill" | "copy" | "copy_from" | "copy_within",
                )
                | (("kagari-core", "array"), 1, "index")
                | (("kagari-alloc", "buffer"), 0, _) => (parent, 1),
                _ => return None,
            }
        }
        _ => return None,
    };
    let signature = |params: &[(&str, Ty)], result: Ty| {
        function.bounds.values().all(Vec::is_empty)
            && function
                .generic_params
                .iter()
                .map(|p| (p.owner.authored(), p.position))
                .eq((0..arity).map(|position| (Some(binder), position)))
            && function
                .params
                .iter()
                .map(|p| (p.name.as_str(), &p.ty))
                .eq(params.iter().map(|(name, ty)| (*name, ty)))
            && function.return_type == result
    };
    let parameter = |position| {
        GenericParam {
            owner: binder.into(),
            position,
        }
        .as_type()
    };
    let t = parameter(0);
    let uint = Ty::builtin(BuiltinType::U64);
    let unit = Ty::builtin(BuiltinType::Unit);
    let root = DefinitionId::root(module.clone()).expect("collected declaration");
    let nominal = |kind, name: &str, arguments| NominalTy {
        declaration: root.child(kind, name, 0).expect("language type"),
        arguments,
        associated_types: Default::default(),
    };
    let storage =
        |name, arguments| Ty::native_object(nominal(DefinitionKind::NativeType, name, arguments));
    let future = |output| {
        Ty::native_object(NominalTy {
            declaration: binding::future_declaration(),
            arguments: vec![output],
            associated_types: Default::default(),
        })
    };
    if owner == ("kagari-core", "ops") {
        let kind = match name {
            "range_bound" => RangeKind::Exclusive,
            "inclusive_bound" => RangeKind::Inclusive,
            "from_bound" => RangeKind::From,
            "to_bound" => RangeKind::To,
            "to_inclusive_bound" => RangeKind::ToInclusive,
            "full_bound" => RangeKind::Full,
            _ => return None,
        };
        let element = if kind == RangeKind::Full {
            unit
        } else {
            t.clone()
        };
        return Some(signature(
            &[
                ("range", Ty::range(Box::new(element), kind)),
                ("upper", Ty::builtin(BuiltinType::Bool)),
            ],
            Ty::enumeration(NominalTy {
                declaration: binding::bound_declaration(),
                arguments: vec![t],
                associated_types: Default::default(),
            }),
        ));
    }
    if arity > 1 {
        let b = parameter(1);
        let wrap = |value| {
            if arity == 3 {
                binding::result(value, parameter(2))
            } else {
                value
            }
        };
        return Some(signature(
            &[
                ("left", future(wrap(t.clone()))),
                ("right", future(wrap(b.clone()))),
            ],
            future(wrap(Ty::tuple(vec![t, b]))),
        ));
    }
    if owner == ("kagari-core", "array") && name == "from_fn" {
        let make = Ty::new(TyKind::Function {
            params: vec![uint.clone()],
            result: Box::new(t.clone()),
        });
        return Some(signature(
            &[("count", uint), ("make", make)],
            Ty::array(Box::new(t)),
        ));
    }
    if owner == ("kagari-core", "array") && name == "index" {
        let array = Ty::array(Box::new(t.clone()));
        return Some(
            catalog
                .implementation_signature(binder)
                .is_some_and(|implementation| {
                    implementation.for_type == array
                        && implementation.trait_type.declaration == Protocol::Index.definition()
                        && implementation.trait_type.arguments == [uint.clone()]
                })
                && signature(&[("self", array), ("key", uint)], t),
        );
    }
    let receiver = match owner {
        ("kagari-core", "task") if name == "spawn" => storage("TaskScope", vec![]),
        ("kagari-core", "task") => storage("Task", vec![t.clone()]),
        ("kagari-core", "array") => Ty::array(Box::new(t.clone())),
        _ => storage("Buffer", vec![t.clone()]),
    };
    let this = ("self", receiver.clone());
    let index = ("index", uint.clone());
    let start = ("start", uint.clone());
    let count = ("count", uint.clone());
    let valid = match (owner, name) {
        (("kagari-core", "task"), "spawn") => signature(
            &[this, ("future", future(t.clone()))],
            binding::result(
                storage("Task", vec![t]),
                Ty::enumeration(nominal(DefinitionKind::Enum, "SpawnError", vec![])),
            ),
        ),
        (("kagari-core", "task"), "cancel") => signature(&[this], unit),
        (("kagari-core", "array"), "len") => signature(&[this], uint),
        (("kagari-core", "array"), "fill") => signature(&[this, ("value", t)], unit),
        (("kagari-core", "array"), "copy") => signature(&[this], receiver.clone()),
        (("kagari-core", "array"), "copy_from") => {
            signature(&[this, ("source", receiver.clone())], unit)
        }
        (("kagari-core", "array"), "copy_within") => signature(
            &[this, ("source", uint.clone()), ("target", uint), count],
            unit,
        ),
        (("kagari-alloc", "buffer"), method) => match method {
            "new" => signature(&[("capacity", uint)], receiver.clone()),
            "capacity" => signature(&[this], uint),
            "read" => signature(&[this, index], t),
            "to_array" => signature(&[this, count], Ty::array(Box::new(t))),
            "write" => signature(&[this, index, ("value", t)], unit),
            "copy" => signature(
                &[
                    this,
                    ("source", uint.clone()),
                    ("dest", receiver.clone()),
                    ("target", uint),
                    count,
                ],
                unit,
            ),
            "release" | "shift_left" => signature(&[this, start, count], unit),
            "swap" => signature(&[this, ("left", uint.clone()), ("right", uint)], unit),
            "shift_right" => signature(&[this, start, count, ("value", t)], unit),
            _ => return None,
        },
        _ => return None,
    };
    Some(
        valid
            && catalog
                .inherent_method_by_id(id)
                .is_some_and(|method| method.owner == receiver),
    )
}
