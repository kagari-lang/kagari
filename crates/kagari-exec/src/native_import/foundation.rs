//! Binding identities and contracts reserved by the core Runtime, not by a product.
use crate::{
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::identity::last_segment,
    native_import::NativeImport,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::{
    callable::Signature,
    language::binding,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundationNative {
    RangeBound(RangeKind),
}

impl FoundationNative {
    /// Match an exact free-function identity, never a source expression spelling.
    pub fn for_id(id: &DefinitionId) -> Option<Self> {
        let segment = last_segment(id)?;
        let module = id.module();
        if id.depth() != 1
            || module.package().as_str() != "kagari-core"
            || module.path_len() != 1
            || module.segment(0)? != "ops"
            || segment.kind != DefinitionKind::Function
            || segment.occurrence != 0
        {
            return None;
        }
        Some(Self::RangeBound(match segment.name {
            "range_bound" => RangeKind::Exclusive,
            "inclusive_bound" => RangeKind::Inclusive,
            "from_bound" => RangeKind::From,
            "to_bound" => RangeKind::To,
            "to_inclusive_bound" => RangeKind::ToInclusive,
            "full_bound" => RangeKind::Full,
            _ => return None,
        }))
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
        declaration.concrete_result.is_none()
            && declaration.callable_requirements.is_empty()
            && self.function_matches(&declaration.declaration, &declaration.function)
    }

    pub(crate) fn function_matches(self, id: &DefinitionId, function: &FnDecl) -> bool {
        if Self::for_id(id) != Some(self) {
            return false;
        }
        let signature = self.signature(id);
        function.implementation == CallableImplementation::Native(id.clone())
            && last_segment(id).is_some_and(|part| part.name == function.signature.name)
            && function
                .signature
                .generic_params
                .iter()
                .map(|parameter| (parameter.owner.authored(), parameter.position))
                .eq([(Some(id), 0)])
            && function.signature.bounds.is_empty()
            && function.host_policy.is_none()
            && function.method_policy == Default::default()
            && function
                .signature
                .params
                .iter()
                .map(|parameter| (parameter.name.as_str(), parameter.mutable))
                .eq([("range", false), ("upper", false)])
            && function
                .signature
                .params
                .iter()
                .map(|parameter| &parameter.ty)
                .eq(&signature.params)
            && function.signature.return_type == signature.result
    }

    fn signature(self, id: &DefinitionId) -> Signature {
        let Self::RangeBound(kind) = self;
        let item = GenericParam {
            owner: id.into(),
            position: 0,
        }
        .as_type();
        let range_item = if kind == RangeKind::Full {
            Ty::builtin(BuiltinType::Unit)
        } else {
            item.clone()
        };
        Signature {
            params: vec![
                Ty::range(Box::new(range_item), kind),
                Ty::builtin(BuiltinType::Bool),
            ],
            result: Ty::enumeration(NominalTy {
                declaration: binding::bound_declaration(),
                arguments: vec![item],
                associated_types: Default::default(),
            }),
        }
    }
}
