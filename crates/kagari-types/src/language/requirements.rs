//! Declaration requirements of source-owned operations. Callers establish public
//! membership and reachability independently of these shape checks.
use super::{Protocol, binding, iteration};
use crate::{
    callable::CallableKind,
    declaration::{FnDecl, TraitDef},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

pub(crate) const HASH_METHOD: &str = "hash";

pub(super) fn required_method(
    method: &FnDecl,
    name: &str,
    params: &[(&str, Ty)],
    result: &Ty,
) -> bool {
    let signature = &method.signature;
    method.kind == CallableKind::Required
        && signature.name == name
        && signature.generic_params.is_empty()
        && signature.bounds.is_empty()
        && signature.params.len() == params.len()
        && signature
            .params
            .iter()
            .zip(params)
            .all(|(actual, (name, ty))| !actual.mutable && actual.name == *name && actual.ty == *ty)
        && signature.return_type == *result
}

/// Ordinary library traits whose contracts are required alongside the language roles.
pub fn companions(module: &ModuleIdentity) -> &'static [&'static str] {
    if *module == Protocol::From.module() {
        &["Into", "TryFrom", "TryInto"]
    } else if *module == Protocol::Iterator.module() {
        &["FromIterator", "Sum", "Product"]
    } else if *module == Protocol::Try.module() {
        &["RangeBounds"]
    } else if module.package() == "kagari-core" && module.path_eq(&["str"]) {
        &["FromStr"]
    } else if module.package() == "kagari-core" && module.path_eq(&["default"]) {
        &["Default"]
    } else {
        &[]
    }
}

/// Exact portable header for source operations and their Core companions.
pub fn trait_shape_valid(owner: &DefinitionId, actual: &TraitDef) -> bool {
    check(owner, actual) == Some(true)
}

fn check(owner: &DefinitionId, actual: &TraitDef) -> Option<bool> {
    let name = actual.name.as_str();
    let role = Protocol::from_definition(owner);
    if owner.depth() != 1
        || owner.kind() != Some(DefinitionKind::Trait)
        || owner.name() != Some(name)
        || owner.occurrence() != Some(0)
        || !(role.is_some_and(Protocol::source_operation)
            || companions(owner.module()).contains(&name))
    {
        return None;
    }
    if owner.module() == &Protocol::Iterator.module() {
        return iteration::valid(owner, actual);
    }
    let arity = match name {
        "Try" | "Neg" | "Not" | "Default" | "Debug" | "Display" | "Hash" | "FromStr"
        | "CollectionLiteral" | "FromElements" | "FromEntries" | "FromRepeat" => 0,
        "IndexSet" => 2,
        _ => 1,
    };
    let parameter = |position| GenericParam {
        owner: owner.into(),
        position,
    };
    if actual
        .generic_params
        .iter()
        .cloned()
        .ne((0..arity).map(parameter))
        || !actual.bounds.is_empty()
        || !actual.associated_consts.is_empty()
        || actual.conversion_adapter.is_some() != (name == "TryFrom")
    {
        return None;
    }
    let interface = NominalTy {
        declaration: owner.clone(),
        arguments: actual
            .generic_params
            .iter()
            .map(GenericParam::as_type)
            .collect(),
        associated_types: Default::default(),
    };
    let this = Ty::self_type(owner.clone());
    let projection_of = |source: &NominalTy, name| {
        Some(Ty::new(TyKind::Projection {
            receiver: Box::new(this.clone()),
            interface: Box::new(source.clone()),
            member: source
                .declaration
                .child(DefinitionKind::AssociatedType, name, 0)
                .ok()?,
            arguments: vec![],
        }))
    };
    let projection = |name| projection_of(&interface, name);
    let associated: &[&str] = match name {
        "Try" => &["Output", "Residual"],
        "TryFrom" | "TryInto" => &["Error"],
        "FromStr" => &["Err"],
        "FromElements" => &["Element"],
        "FromEntries" => &["Key", "Value"],
        _ if role.is_some_and(Protocol::operator) => &["Output"],
        _ => &[],
    };
    if actual.associated_types.len() != associated.len()
        || !associated.iter().all(|name| {
            actual.associated_types.iter().any(|a| {
                owner
                    .child(DefinitionKind::AssociatedType, name, 0)
                    .ok()
                    .as_ref()
                    == Some(&a.declaration)
                    && a.generic_params.is_empty()
                    && a.parameter_bounds.is_empty()
                    && a.bounds.is_empty()
            })
        })
    {
        return None;
    }
    let method = |slot, name, params: &[(&str, Ty)], result: &Ty| {
        actual
            .methods
            .get(slot)
            .is_some_and(|m| required_method(m, name, params, result))
    };
    if name == "Try" {
        let residual = projection("Residual")?;
        let output = projection("Output")?;
        let parent = NominalTy {
            declaration: Protocol::FromResidual.definition(),
            arguments: vec![residual.clone()],
            associated_types: Default::default(),
        };
        let flow = Ty::enumeration(NominalTy {
            declaration: binding::control_flow_declaration(),
            arguments: vec![residual, output.clone()],
            associated_types: Default::default(),
        });
        return Some(
            actual.supertraits == [parent]
                && actual.methods.len() == 2
                && method(0, "from_output", &[("output", output)], &this)
                && method(1, "branch", &[("self", this)], &flow),
        );
    }
    if name == "IndexSet" {
        let [key, value] = interface.arguments.as_slice() else {
            return None;
        };
        let index = Protocol::Index.definition();
        let output = index
            .child(DefinitionKind::AssociatedType, "Output", 0)
            .ok()?;
        let parent = NominalTy {
            declaration: index,
            arguments: vec![key.clone()],
            associated_types: [(output, value.clone())].into(),
        };
        let params = [
            ("self", this),
            ("key", key.clone()),
            ("value", value.clone()),
        ];
        return Some(
            actual.supertraits == [parent]
                && actual.methods.len() == 1
                && method(0, "index_set", &params, &Ty::builtin(BuiltinType::Unit)),
        );
    }
    let parent = match name {
        "FromElements" | "FromEntries" => Some(Protocol::CollectionLiteral),
        "FromRepeat" => Some(Protocol::FromElements),
        _ => None,
    }
    .map(|protocol| NominalTy {
        declaration: protocol.definition(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    if actual.supertraits != parent.as_slice() {
        return None;
    }
    let argument = interface.single_argument().cloned();
    if name == "RangeBounds" {
        let bound = Ty::enumeration(NominalTy {
            declaration: binding::bound_declaration(),
            arguments: vec![argument?],
            associated_types: Default::default(),
        });
        let receiver = [("self", this)];
        return Some(
            actual.methods.len() == 2
                && method(0, "start_bound", &receiver, &bound)
                && method(1, "end_bound", &receiver, &bound),
        );
    }
    let (selector, params, result) = match name {
        "CollectionLiteral" => (
            "begin_literal",
            vec![("hint", Ty::builtin(BuiltinType::U64))],
            this,
        ),
        "FromElements" => (
            "append",
            vec![("self", this.clone()), ("item", projection("Element")?)],
            Ty::builtin(BuiltinType::Unit),
        ),
        "FromEntries" => (
            "put",
            vec![
                ("self", this.clone()),
                ("key", projection("Key")?),
                ("value", projection("Value")?),
            ],
            Ty::builtin(BuiltinType::Unit),
        ),
        "FromRepeat" => (
            "from_repeat",
            vec![
                ("value", projection_of(parent.as_ref()?, "Element")?),
                ("count", Ty::builtin(BuiltinType::U64)),
            ],
            this,
        ),
        "Hash" => (
            HASH_METHOD,
            vec![("self", this)],
            Ty::builtin(BuiltinType::I64),
        ),
        "Debug" => (
            "debug",
            vec![("self", this)],
            Ty::builtin(BuiltinType::String),
        ),
        "Display" => (
            "display",
            vec![("self", this)],
            Ty::builtin(BuiltinType::String),
        ),
        "FromStr" => (
            "from_str",
            vec![("text", Ty::builtin(BuiltinType::String))],
            binding::result(this.clone(), projection("Err")?),
        ),
        "Default" => ("default", vec![], this),
        "From" => ("from", vec![("value", argument?)], this),
        "FromResidual" => ("from_residual", vec![("residual", argument?)], this),
        "Into" => ("into", vec![("self", this)], argument?),
        "TryFrom" => {
            let adapter = actual.conversion_adapter.as_ref()?;
            if !adapter.valid_in(owner, actual) || binding::result_declaration() != adapter.result {
                return None;
            }
            (
                "try_from",
                vec![("value", argument?)],
                actual.methods.first()?.signature.return_type.clone(),
            )
        }
        "TryInto" => (
            "try_into",
            vec![("self", this.clone())],
            binding::result(argument?, projection("Error")?),
        ),
        _ if role.is_some_and(Protocol::operator) => {
            let (selector, operand) = role?.operator_method()?;
            let result = projection("Output")?;
            let mut params = vec![("self", this)];
            if let Some(operand) = operand {
                params.push((operand, argument?));
            }
            (selector, params, result)
        }
        _ => return None,
    };
    Some(actual.methods.len() == 1 && method(0, selector, &params, &result))
}
