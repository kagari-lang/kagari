//! Declaration requirements of source-owned operations. Callers establish public
//! membership and reachability independently of these shape checks.
use super::{Protocol, binding, iteration};
use crate::{
    callable::{CallableImplementation, MethodPolicy},
    declaration::{FnDecl, TraitDef},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

pub(crate) const HASH_METHOD: &str = "hash";

pub(super) fn required_method(
    method: &FnDecl,
    name: &str,
    params: &[(&str, Ty)],
    result: &Ty,
) -> bool {
    method.name == name
        && method.implementation == CallableImplementation::Required
        && method.method_policy == MethodPolicy::default()
        && method.host_policy.is_none()
        && method.generic_params.is_empty()
        && method.bounds.is_empty()
        && method.params.len() == params.len()
        && method
            .params
            .iter()
            .zip(params)
            .all(|(actual, (name, ty))| !actual.mutable && actual.name == *name && actual.ty == *ty)
        && method.return_type == *result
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

/// Exact portable header for arithmetic, propagation, and ordinary core conversions.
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
    let generic = !matches!(
        name,
        "Try" | "Neg" | "Not" | "Default" | "Debug" | "Display" | "Hash" | "FromStr"
    );
    let param = GenericParam {
        owner: owner.into(),
        position: 0,
    };
    let argument = param.as_type();
    if actual
        .generic_params
        .iter()
        .cloned()
        .ne(generic.then_some(param))
        || !actual.bounds.is_empty()
        || !actual.associated_consts.is_empty()
        || actual.conversion_adapter.is_some() != (name == "TryFrom")
    {
        return None;
    }
    let interface = NominalTy {
        declaration: owner.clone(),
        arguments: generic.then(|| argument.clone()).into_iter().collect(),
        associated_types: Default::default(),
    };
    let this = Ty::SelfType(owner.clone());
    let projection = |name| {
        Some(Ty::Projection {
            receiver: Box::new(this.clone()),
            interface: Box::new(interface.clone()),
            member: owner.child(DefinitionKind::AssociatedType, name, 0).ok()?,
            arguments: vec![],
        })
    };
    let associated: &[&str] = match name {
        "Try" => &["Output", "Residual"],
        "TryFrom" | "TryInto" => &["Error"],
        "FromStr" => &["Err"],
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
        let flow = Ty::Enum(NominalTy {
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
    if !actual.supertraits.is_empty() {
        return None;
    }
    if name == "RangeBounds" {
        let bound = Ty::Enum(NominalTy {
            declaration: binding::bound_declaration(),
            arguments: vec![argument],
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
        "Hash" => (
            HASH_METHOD,
            vec![("self", this)],
            Ty::Builtin(BuiltinType::I64),
        ),
        "Debug" => (
            "debug",
            vec![("self", this)],
            Ty::Builtin(BuiltinType::String),
        ),
        "Display" => (
            "display",
            vec![("self", this)],
            Ty::Builtin(BuiltinType::String),
        ),
        "FromStr" => (
            "from_str",
            vec![("text", Ty::Builtin(BuiltinType::String))],
            binding::result(this.clone(), projection("Err")?),
        ),
        "Default" => ("default", vec![], this),
        "From" => ("from", vec![("value", argument)], this),
        "FromResidual" => ("from_residual", vec![("residual", argument)], this),
        "Into" => ("into", vec![("self", this)], argument),
        "TryFrom" => {
            let adapter = actual.conversion_adapter.as_ref()?;
            if !adapter.valid_in(owner, actual) || binding::result_declaration() != adapter.result {
                return None;
            }
            (
                "try_from",
                vec![("value", argument)],
                actual.methods.first()?.return_type.clone(),
            )
        }
        "TryInto" => (
            "try_into",
            vec![("self", this.clone())],
            binding::result(argument, projection("Error")?),
        ),
        _ if role.is_some_and(Protocol::operator) => {
            let (selector, operand) = match role? {
                Protocol::Add => ("add", Some("rhs")),
                Protocol::Sub => ("sub", Some("rhs")),
                Protocol::Mul => ("mul", Some("rhs")),
                Protocol::Div => ("div", Some("divisor")),
                Protocol::Rem => ("rem", Some("divisor")),
                Protocol::BitAnd => ("bitand", Some("rhs")),
                Protocol::BitOr => ("bitor", Some("rhs")),
                Protocol::BitXor => ("bitxor", Some("rhs")),
                Protocol::Shl => ("shl", Some("count")),
                Protocol::Shr => ("shr", Some("count")),
                Protocol::Neg => ("neg", None),
                Protocol::Not => ("not", None),
                Protocol::Index => ("index", Some("key")),
                Protocol::Fn => ("call", Some("args")),
                _ => return None,
            };
            let result = projection("Output")?;
            let mut params = vec![("self", this)];
            if let Some(operand) = operand {
                params.push((operand, argument));
            }
            (selector, params, result)
        }
        _ => return None,
    };
    Some(actual.methods.len() == 1 && method(0, selector, &params, &result))
}
