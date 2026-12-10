//! Binding identities and contracts reserved by the core Runtime, not by a product.
use crate::{
    declarations::{NativeDeclaration, callable::CallableImplementation},
    exec_types::{PublicItem, identity::last_segment, type_contract},
    native_import::NativeImport,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    callable::Signature,
    language::{binding, schema::CoreEnum},
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundationNative {
    RangeBound(RangeKind),
    MakeErrResidual,
    ForwardErrOrigin,
}

impl FoundationNative {
    /// Match an exact free-function identity, never a source expression spelling.
    pub fn for_id(id: &DefinitionId) -> Option<Self> {
        let segment = last_segment(id)?;
        let module = id.module();
        if id.depth() != 1
            || module.package().as_str() != "kagari-core"
            || module.path_len() != 1
            || segment.kind != DefinitionKind::Function
            || segment.occurrence != 0
        {
            return None;
        }
        match module.segment(0)? {
            "ops" => Some(Self::RangeBound(match segment.name {
                "range_bound" => RangeKind::Exclusive,
                "inclusive_bound" => RangeKind::Inclusive,
                "from_bound" => RangeKind::From,
                "to_bound" => RangeKind::To,
                "to_inclusive_bound" => RangeKind::ToInclusive,
                "full_bound" => RangeKind::Full,
                _ => return None,
            })),
            "result" => match segment.name {
                "make_err_residual" => Some(Self::MakeErrResidual),
                "forward_err_origin" => Some(Self::ForwardErrOrigin),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn import_allowed(import: &NativeImport, caller: &ModuleIdentity) -> bool {
        let declaration = &import.instance.declaration;
        if Self::for_id(declaration).is_none() && Self::for_id(&import.binding).is_none() {
            return true;
        }
        declaration == &import.binding && declaration.module() == caller
    }

    /// Independently specify the checked ABI of the implementation. The carried
    /// declaration is evidence to compare, not a way to choose what Rust accepts.
    pub fn declaration_matches(self, declaration: &NativeDeclaration) -> bool {
        let id = &declaration.declaration;
        if Self::for_id(id) != Some(self) {
            return false;
        }
        let (arity, signature) = self.signature(id);
        let function = &declaration.function;
        function.implementation == CallableImplementation::Native(id.clone())
            && {
                let view = id;
                last_segment(view).is_some_and(|part| part.name == function.signature.name)
            }
            && function
                .signature
                .generic_params
                .iter()
                .map(|parameter| (parameter.owner.authored(), parameter.position))
                .eq((0..arity).map(|position| (Some(id), position)))
            && function.signature.bounds.is_empty()
            && function.host_policy.is_none()
            && function.method_policy == Default::default()
            && function
                .signature
                .params
                .iter()
                .all(|parameter| !parameter.mutable)
            && function
                .signature
                .params
                .iter()
                .map(|parameter| &parameter.ty)
                .eq(&signature.params)
            && function.signature.return_type == signature.result
            && declaration.concrete_result.is_none()
            && declaration.callable_requirements.is_empty()
    }

    pub fn schema_matches(self, owner: &ModuleIdentity, items: &[PublicItem]) -> bool {
        if matches!(self, Self::RangeBound(_)) {
            return true;
        }
        let id = binding::result_declaration();
        type_contract(owner, items, &id)
            .is_some_and(|schema| CoreEnum::Result.shape_valid(&id, schema.shape()))
    }

    fn signature(self, id: &DefinitionId) -> (usize, Signature) {
        let parameter = |position| {
            GenericParam {
                owner: id.into(),
                position,
            }
            .as_type()
        };
        let never = Ty::builtin(BuiltinType::Never);
        let result = |value, error| binding::result(value, error);
        let (arity, params, result) = match self {
            Self::RangeBound(kind) => {
                let item = parameter(0);
                let range_item = if kind == RangeKind::Full {
                    Ty::builtin(BuiltinType::Unit)
                } else {
                    item.clone()
                };
                let bound = Ty::enumeration(NominalTy {
                    declaration: binding::bound_declaration(),
                    arguments: vec![item],
                    associated_types: Default::default(),
                });
                (
                    1,
                    vec![
                        Ty::range(Box::new(range_item), kind),
                        Ty::builtin(BuiltinType::Bool),
                    ],
                    bound,
                )
            }
            Self::MakeErrResidual => {
                let residual = result(never, parameter(1));
                (
                    2,
                    vec![result(parameter(0), parameter(1)), residual.clone()],
                    residual,
                )
            }
            Self::ForwardErrOrigin => {
                let converted = result(parameter(0), parameter(2));
                (
                    3,
                    vec![result(never, parameter(1)), converted.clone()],
                    converted,
                )
            }
        };
        (arity, Signature { params, result })
    }
}
