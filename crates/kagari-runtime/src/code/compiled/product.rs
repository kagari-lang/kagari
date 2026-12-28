//! Bind only the installed Buffer provider to its verified native window.
use crate::native::{
    array::PreparedBuffer,
    binding::{PreparedNativeCall, PreparedNativeResult, PreparedRefResult},
};
use kagari_bytecode::verify::groups::Action;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::native::BufferMethod,
    jit::{CallSite, Home, InstalledOp, JitSlot, NativeSsa},
    layout::{storage::StorageLayouts, transport::GroupLayout},
};
use std::sync::Arc;

pub(super) fn bind(
    linked: &PreparedNativeCall,
    buffer: PreparedBuffer,
    site: CallSite,
    [receiver, scalar]: [u32; 2],
    action: Action,
    ssa: &NativeSsa,
    layouts: &StorageLayouts,
) -> Option<InstalledOp> {
    let Action::BufferGroup { base, result } = action else {
        return None;
    };
    let args = site.args;
    // A staged receiver is read from the bank, not the snapshot definition.
    // Leave that window with the original grouped helper.
    if !args.deferred
        || args.roots != 1
        || u32::from(args.ref_base) != receiver
        || u32::from(args.scalars.base) != base.map_or(scalar, u32::from)
    {
        return None;
    }
    // Sealed signatures already establish equality with the receiver's T.
    // Never infer T from the physical storage index or a shared child recipe.
    let element = match (buffer.operation, &linked.result) {
        (
            BufferMethod::Read,
            PreparedNativeResult::Ref {
                encoding: PreparedRefResult::Direct(element),
                vtable: None,
            },
        ) if !EXECUTION_CANCELLATION => element,
        (BufferMethod::Write, PreparedNativeResult::Unit) => linked.signature.params.last()?,
        _ => return None,
    };
    let layout = layouts.shared_product(element)?;
    let words = layout.scalar_fields()?.len();
    let GroupLayout::Product(types) = ssa
        .applications
        .as_ref()?
        .values
        .transport(element, true, words)
        .ok()?
    else {
        return None;
    };
    if words != types.width() || layouts.array(element) != buffer.storage {
        return None;
    }
    match (buffer.operation, result, site.result) {
        (BufferMethod::Read, Some(home), JitSlot::Group(ids, None))
            if args.scalars.count == 1
                && home.layout == GroupLayout::Product(types)
                && ids.width() == words
                && ids.as_slice().iter().enumerate().all(|(i, &id)| {
                    matches!(ssa.homes.get(id as usize), Some(Home::Scalar(slot))
                        if usize::from(*slot) == usize::from(home.first) + i)
                }) =>
        {
            Some(InstalledOp::ReadProduct {
                element: element.clone(),
                layout: Arc::clone(layout),
            })
        }
        (BufferMethod::Write, None, JitSlot::Empty)
            if base.is_some() && usize::from(args.scalars.count) == 1 + words =>
        {
            Some(InstalledOp::WriteProduct {
                element: element.clone(),
                layout: Arc::clone(layout),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::binding::NativeInvoker;
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    };
    use kagari_exec::{
        jit::{BodyLayouts, CallArgs, CallTarget, ComponentHome, NativeEffect, ScalarSnapshot},
        layout::{StructFieldLayout, StructLayout, logical::Applications, transport::ScalarGroup},
    };
    use kagari_types::{
        callable::Signature,
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
        visibility::Visibility,
    };

    #[test]
    fn grouped_access_requires_the_installed_result_and_relocated_window() {
        let cancel = CancellationToken::default();
        let declaration = DefinitionId::root(ModuleIdentity::single_file("value.kgr"))
            .unwrap()
            .child(DefinitionKind::Struct, "Id", 0)
            .unwrap();
        let uint = Ty::builtin(BuiltinType::U64);
        let record = StructLayout {
            fields: vec![StructFieldLayout {
                visibility: Visibility::Public,
                declaration: declaration.child(DefinitionKind::Field, "id", 0).unwrap(),
                name: "id".into(),
                ty: uint.clone(),
                mutable: false,
            }],
            declaration,
            arguments: vec![],
            is_value: true,
        };
        let element = record.application();
        let owner = Ty::native_object(NominalTy {
            declaration: DefinitionId::root(
                ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap(),
            )
            .and_then(|root| root.child(DefinitionKind::NativeType, "Buffer", 0))
            .unwrap(),
            arguments: vec![element.clone()],
            associated_types: Default::default(),
        });
        let values = Applications::derive(
            [element.clone()].into_iter(),
            |_| Some(&record),
            |_| None,
            [].into_iter(),
            &cancel,
        )
        .unwrap();
        let layouts = StorageLayouts::default()
            .with_products(&values, &cancel)
            .unwrap();
        let home = ComponentHome {
            logical: 1,
            first: 2,
            layout: GroupLayout::Product(ScalarGroup::One([BuiltinType::U64])),
        };
        let ssa = NativeSsa {
            homes: Box::new([Home::Scalar(0), Home::Root(0), Home::Scalar(2)]),
            applications: Some(Arc::new(BodyLayouts {
                values: Arc::new(values),
                groups: Box::new([home]),
            })),
            ..Default::default()
        };
        let mut buffer = PreparedBuffer {
            operation: BufferMethod::Write,
            storage: layouts.array(&element),
        };
        let mut linked = PreparedNativeCall {
            invoker: NativeInvoker::Buffer(buffer),
            selected: Box::default(),
            signature: Signature {
                params: vec![owner, uint, element.clone()],
                result: Ty::builtin(BuiltinType::Unit),
            },
            argument_counts: [2, 1],
            payload_tags: Box::default(),
            result: PreparedNativeResult::Unit,
        };
        let mut site = CallSite {
            pc: 4,
            self_tail: false,
            target: CallTarget::Native(0),
            result: JitSlot::Empty,
            args: CallArgs {
                deferred: false,
                ref_base: 2,
                roots: 1,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: 6,
                    count: 2,
                },
            },
        };
        let write = Action::BufferGroup {
            base: Some(6),
            result: None,
        };
        let select = |linked: &PreparedNativeCall, site, action| {
            let NativeInvoker::Buffer(buffer) = linked.invoker else {
                unreachable!()
            };
            bind(linked, buffer, site, [2, 3], action, &ssa, &layouts)
        };
        assert_eq!(select(&linked, site, write), None);
        site.args.deferred = true;
        let op = select(&linked, site, write).unwrap();
        assert!(op.indexed());
        assert_eq!(op.effect(), NativeEffect::Store);
        assert!(
            matches!(op, InstalledOp::WriteProduct { layout, .. } if Arc::ptr_eq(&layout, layouts.shared_product(&element).unwrap()))
        );
        site.args.scalars.base = 3;
        assert_eq!(select(&linked, site, write), None);
        site.args.scalars.base = 6;
        site.args.roots = 2;
        assert_eq!(select(&linked, site, write), None);
        site.args.roots = 1;
        buffer.operation = BufferMethod::ShiftRight;
        linked.invoker = NativeInvoker::Buffer(buffer);
        assert_eq!(select(&linked, site, write), None);

        buffer.operation = BufferMethod::Read;
        linked.invoker = NativeInvoker::Buffer(buffer);
        linked.signature.params.pop();
        linked.signature.result = element.clone();
        linked.argument_counts = [1, 1];
        let reply = |vtable| PreparedNativeResult::Ref {
            encoding: PreparedRefResult::Direct(element.clone()),
            vtable,
        };
        linked.result = reply(None);
        site.args.scalars.base = 3;
        site.args.scalars.count = 1;
        site.result = JitSlot::Group(ScalarGroup::One([2]), None);
        let read = Action::BufferGroup {
            base: None,
            result: Some(home),
        };
        let op = select(&linked, site, read);
        if EXECUTION_CANCELLATION {
            assert_eq!(op, None);
        } else {
            let op = op.unwrap();
            assert!(op.indexed());
            assert_eq!(op.effect(), NativeEffect::Local);
            assert!(matches!(op, InstalledOp::ReadProduct { element: ty, .. } if ty == element));
            linked.result = reply(Some(0));
            assert_eq!(select(&linked, site, read), None);
        }
    }
}
