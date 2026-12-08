//! Exact Compact carriers for bundled collection operations.
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::compact::program::SlotBank;
use kagari_exec::{declarations::NativeDeclaration, native_import::NativeImport};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};

use crate::{
    kernel::code::{
        aggregate::NativeOptionLayout,
        interfaces::{InterfaceCall, ViewId},
    },
    native::bundled::collections::Shape,
};

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) struct PreparedCollection {
    pub(in crate::kernel) shape: Shape,
    pub(in crate::kernel) view: ViewId,
    pub(in crate::kernel) len: InterfaceCall,
    pub(in crate::kernel) iter: InterfaceCall,
    pub(in crate::kernel) cursor: ViewId,
    pub(in crate::kernel) next: InterfaceCall,
    pub(in crate::kernel) option: NativeOptionLayout,
    pub(in crate::kernel) pair: Option<[(SlotBank, usize); 2]>,
}

pub(in crate::kernel) struct CollectionTypes<'a> {
    pub(in crate::kernel) view: &'a NominalTy,
    pub(in crate::kernel) item: Ty,
    pub(in crate::kernel) pair: Option<[(SlotBank, usize); 2]>,
}

impl<'a> CollectionTypes<'a> {
    pub(in crate::kernel) fn check(shape: Shape, import: &'a NativeImport) -> Option<Self> {
        let [left, right] = import.signature.params.as_slice() else {
            return None;
        };
        let view = collection_view(left, shape, false)?;
        let bool_ty = Ty::builtin(BuiltinType::Bool);
        if view.arguments != import.instance.arguments
            || left != right
            || import.signature.result != bool_ty
            || import.callables.len() != shape.components()
        {
            return None;
        }
        let partial_eq = Protocol::PartialEq.definition();
        let eq = partial_eq.child(DefinitionKind::Method, "eq", 0).ok()?;
        for (ty, call) in view.arguments.iter().zip(&import.callables) {
            let requirement = &call.requirement;
            if requirement.receiver != *ty
                || requirement.interface.declaration != partial_eq
                || !requirement.interface.arguments.is_empty()
                || !requirement.interface.associated_types.is_empty()
                || requirement.member != eq
                || !requirement.arguments.is_empty()
                || call.signature.params != [ty.clone(), ty.clone()]
                || call.signature.result != bool_ty
            {
                return None;
            }
        }
        let (item, pair) = match view.arguments.as_slice() {
            [item] => (item.clone(), None),
            [key, value] => {
                let k = SlotBank::for_value(key);
                let v = SlotBank::for_value(value);
                (
                    Ty::tuple(view.arguments.clone()),
                    Some([(k, 0), (v, usize::from(k == v))]),
                )
            }
            _ => unreachable!("checked shape arity"),
        };
        Some(Self { view, item, pair })
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) struct CollectionDebug {
    pub(in crate::kernel) shape: Shape,
    pub(in crate::kernel) mutable: bool,
}

impl CollectionDebug {
    pub(super) fn authorizes(self, declaration: &NativeDeclaration) -> bool {
        let function = &declaration.function;
        let signature = &function.signature;
        let [receiver] = signature.params.as_slice() else {
            return false;
        };
        let Some(view) = collection_view(&receiver.ty, self.shape, self.mutable) else {
            return false;
        };
        let id = &declaration.declaration;
        id.module() == view.declaration.module()
            && id.kind() == Some(DefinitionKind::Method)
            && id.name() == Some("debug")
            && id.occurrence() == Some(0)
            && id.parent().is_some_and(|parent| {
                parent.depth() == 1 && parent.kind() == Some(DefinitionKind::Impl)
            })
            && function.host_policy.is_none()
            && function.method_policy.receiver_access.is_none()
            && declaration.callable_requirements.is_empty()
            && declaration.concrete_result.is_none()
            && receiver.name == "self"
            && !receiver.mutable
            && signature.bounds.is_empty()
            && signature.return_type == Ty::builtin(BuiltinType::String)
            && signature.generic_params.len() == view.arguments.len()
            && signature
                .generic_params
                .iter()
                .zip(&view.arguments)
                .all(|(parameter, argument)| parameter.as_type() == *argument)
    }

    pub(super) fn prepare(self, import: &NativeImport) -> Option<&NominalTy> {
        let [receiver] = import.signature.params.as_slice() else {
            return None;
        };
        let view = collection_view(receiver, self.shape, self.mutable)?;
        (view.arguments == import.instance.arguments
            && import.signature.result == Ty::builtin(BuiltinType::String)
            && import.receiver_access.is_none()
            && import.result_adapter.is_none()
            && import.requirements.is_empty()
            && import.callables.is_empty())
        .then_some(view)
    }
}

fn collection_view(ty: &Ty, shape: Shape, mutable: bool) -> Option<&NominalTy> {
    let TyKind::Trait(view) = ty.kind() else {
        return None;
    };
    let id = &view.declaration;
    (id.depth() == 1
        && id.kind() == Some(DefinitionKind::Trait)
        && id.name() == Some(shape.interface_name(mutable))
        && id.occurrence() == Some(0)
        && id.module().package() == "kagari-std"
        && id.module().path_eq(&["collections"])
        && view.associated_types.is_empty()
        && view.arguments.len() == shape.components())
    .then_some(view)
}
