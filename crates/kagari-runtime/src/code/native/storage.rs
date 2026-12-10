use std::collections::HashSet;

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::program::CompactProgram;
use kagari_exec::{
    declarations::{TypeDef, TypeDefKind},
    exec_types::PublicItem,
    native_import::NativeImport,
};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    code::{LinkError, ProgramImage, poll},
    native::binding::{
        NativeLinkFault,
        storage::{ManagedStorage, NativeStorageFault},
    },
};

impl ProgramImage {
    pub(crate) fn native_storage(&self) -> &ManagedStorage {
        &self.natives.storage
    }
}

pub(super) fn link(
    program: &CompactProgram,
    installed: Option<&ManagedStorage>,
    previous: Option<&ManagedStorage>,
    has_open_generic_calls: bool,
    cancel: &CancellationToken,
) -> Result<ManagedStorage, LinkError> {
    poll(cancel)?;
    let mut linked =
        ManagedStorage::stage(installed, previous, cancel).map_err(|_| LinkError::Cancelled)?;
    if let Some(installed) = installed.filter(|storage| !storage.is_empty()) {
        link_declarations(&mut linked, program, installed, cancel)?;
    }
    if has_open_generic_calls || linked.has_open_generics() {
        let mut seen = HashSet::new();
        for import in program
            .modules
            .iter()
            .flat_map(|module| &module.native_imports)
        {
            prepare_import(&mut linked, &mut seen, import, cancel)?;
        }
    }
    Ok(linked)
}

fn link_declarations(
    storage: &mut ManagedStorage,
    program: &CompactProgram,
    installed: &ManagedStorage,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut link_type = |id: DefinitionId, definition: &TypeDef| {
        storage
            .link_type(installed, id.clone(), definition)
            .map_err(|_| LinkError::NativeStorage(id))
    };
    for module in &program.modules {
        poll(cancel)?;
        for item in &module.contract.public_items {
            poll(cancel)?;
            if let PublicItem::Type(definition) = item
                && matches!(definition.kind, TypeDefKind::NativeStorage(_))
            {
                let id = DefinitionId::root(module.identity.clone())
                    .and_then(|owner| {
                        owner.child(definition.kind.definition_kind(), &definition.name, 0)
                    })
                    .expect("verified public Native storage identity");
                link_type(id, definition)?;
            }
        }
        for ty in &module.contract.private_types {
            poll(cancel)?;
            if matches!(ty.definition.kind, TypeDefKind::NativeStorage(_)) {
                link_type(ty.declaration.clone(), &ty.definition)?;
            }
        }
    }
    Ok(())
}

fn prepare_import<'a>(
    storage: &mut ManagedStorage,
    seen: &mut HashSet<&'a Ty>,
    import: &'a NativeImport,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    poll(cancel)?;
    let mut pending = Vec::new();
    pending.extend(&import.instance.arguments);
    pending.extend(&import.signature.params);
    pending.push(&import.signature.result);
    if let Some(adapter) = &import.result_adapter {
        pending.push(&adapter.receiver);
        pending.extend(&adapter.implementation.arguments);
    }
    for call in &import.callables {
        poll(cancel)?;
        pending.extend(&call.instance.arguments);
        pending.extend(&call.signature.params);
        pending.push(&call.signature.result);
    }
    let storage_fault = |source| {
        if source == NativeStorageFault::Cancelled {
            LinkError::Cancelled
        } else {
            LinkError::NativeImport {
                declaration: import.instance.declaration.clone(),
                source: NativeLinkFault::Storage(source),
            }
        }
    };
    while let Some(ty) = pending.pop() {
        poll(cancel)?;
        if !seen.insert(ty) {
            continue;
        }
        storage
            .prepare_type_token(ty, cancel)
            .map_err(storage_fault)?;
        match ty.kind() {
            TyKind::NativeObject(nominal)
            | TyKind::Struct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::Trait(nominal) => {
                if let TyKind::NativeObject(_) = ty.kind() {
                    storage.prepare_generic(ty, cancel).map_err(storage_fault)?;
                }
                // Includes Option payloads and the associated bindings of interfaces.
                pending.extend(&nominal.arguments);
                pending.extend(nominal.associated_types.values());
            }
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            // Import carrier types have already been checked to be concrete.
            TyKind::Builtin(_)
            | TyKind::Host(_)
            | TyKind::Projection { .. }
            | TyKind::SelfType(_)
            | TyKind::Parameter(_)
            | TyKind::Infer(_)
            | TyKind::Unknown
            | TyKind::Error => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{any::TypeId, sync::Arc};

    use kagari_base::identity::{DefinitionKind, ModuleIdentity};
    use kagari_bytecode::{
        program::{ConstantOperand, SlotType, TypedConstant},
        word::{Opcode, Operands},
    };
    use kagari_exec::{
        declarations::{
            FnDecl, NativeDeclaration, TypeDeclaration, callable::CallableImplementation,
            native::NativeStorageLayout,
        },
        exec_types::ConcreteFunctionIdentity,
    };
    use kagari_types::{
        callable::Signature,
        declaration::FnSignatureCore,
        language::binding::option_declaration,
        scalar::BuiltinType,
        ty::{GenericParam, NominalTy},
    };

    use crate::{
        code::{
            Bindings, StagedProgram,
            tests::{add_body, emit, empty_product, verify, wire_draft},
        },
        heap::storage::native::lanes::{LaneKind, LaneLayout, LaneValue},
        native::{
            binding::{NativeBindings, storage::GenericLane},
            managed::{ManagedType, NativeTarget},
        },
        vm::{Limits, Value, Vm, publication::SharedProgram},
    };

    use super::{
        CancellationToken, CompactProgram, DefinitionId, LinkError, NativeImport, NativeLinkFault,
        NativeStorageFault, PublicItem, Ty, TypeDef, TypeDefKind, link,
    };

    const PACKAGE: &str = "open-storage-link";
    const LANES: &[GenericLane] = &[
        GenericLane::TypeParam(0),
        GenericLane::Scalar(BuiltinType::U8),
    ];

    crate::native_data! {
        struct Closed {}
    }

    impl ManagedType for Closed {
        const TARGET: NativeTarget = NativeTarget::new(PACKAGE, &[], "Closed");
    }

    fn origin() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root(PACKAGE)).unwrap()
    }

    fn storage_declaration(name: &str, arity: usize) -> TypeDeclaration {
        let declaration = origin().child(DefinitionKind::NativeType, name, 0).unwrap();
        let definition = TypeDef {
            name: name.into(),
            kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            generic_params: (0..arity)
                .map(|position| GenericParam {
                    owner: declaration.clone().into(),
                    position,
                })
                .collect(),
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        };
        TypeDeclaration {
            declaration,
            definition,
        }
    }

    fn nominal(declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
        NominalTy {
            declaration,
            arguments,
            associated_types: Default::default(),
        }
    }

    fn application(element: Ty) -> Ty {
        let container = origin()
            .child(DefinitionKind::NativeType, "Buffer", 0)
            .unwrap();
        Ty::native_object(nominal(container, vec![element]))
    }

    fn item(name: &str) -> Ty {
        Ty::structure(nominal(
            origin().child(DefinitionKind::Struct, name, 0).unwrap(),
            vec![],
        ))
    }

    // The storage linker consumes checked contract metadata, not bodies. These
    // fixtures exercise that boundary directly without constructing adapters.
    fn product(declaration: &TypeDeclaration, results: Vec<Ty>) -> CompactProgram {
        let mut product = empty_product(PACKAGE);
        let module = &mut product.modules[0];
        module.identity = origin().module().clone();
        module
            .contract
            .public_items
            .push(PublicItem::Type(declaration.definition.clone()));
        for (index, result) in results.into_iter().enumerate() {
            let id = origin()
                .child(DefinitionKind::Function, &format!("native_{index}"), 0)
                .unwrap();
            module.native_imports.push(NativeImport {
                receiver_access: None,
                result_adapter: None,
                instance: ConcreteFunctionIdentity {
                    declaration: id.clone(),
                    arguments: vec![],
                    generated: None,
                },
                binding: id,
                signature: Signature {
                    params: vec![],
                    result,
                },
                requirements: vec![],
                callables: vec![],
            });
        }
        product
    }

    #[test]
    fn absent_middle_image_preserves_tags_without_committing_sibling_tags() {
        let cancel = CancellationToken::default();
        let open = storage_declaration("Buffer", 1);
        let closed = storage_declaration("Closed", 0);
        let mut bindings = NativeBindings::default();
        bindings.bind_generic_storage::<u32>(&open, LANES).unwrap();
        bindings.bind_storage::<Closed>(&closed).unwrap();
        let installed = Some(bindings.storage());

        let first = application(item("Foo"));
        let optional = Ty::enumeration(nominal(option_declaration(), vec![first.clone()]));
        let a = link(
            &product(&open, vec![optional]),
            installed,
            None,
            false,
            &cancel,
        )
        .unwrap();
        let entry = a.generic(&first).unwrap();
        assert_eq!(
            entry.tag, 1,
            "the absent closed declaration already reserves tag zero"
        );
        assert_eq!(entry.payload, TypeId::of::<u32>());
        assert_eq!(
            entry.lanes.as_ref(),
            &[item("Foo"), Ty::builtin(BuiltinType::U8)]
        );
        assert_eq!(
            entry.layouts.as_ref(),
            &[LaneKind::Ref, LaneKind::U8].map(LaneLayout::Prefix)
        );
        assert_eq!(entry.tokens.len(), 2);
        assert_ne!(entry.tokens[0], entry.tokens[1]);
        for (ty, &token) in entry.lanes.iter().zip(&entry.tokens) {
            assert_eq!(a.type_token(ty), Some(token));
        }

        let stale_only = application(Ty::builtin(BuiltinType::String));
        let sibling = link(
            &product(&open, vec![stale_only.clone()]),
            installed,
            Some(&a),
            false,
            &cancel,
        )
        .unwrap();
        let tentative_tag = sibling.generic(&stale_only).unwrap().tag;
        assert_eq!(tentative_tag, 2);

        let b = link(
            &product(&closed, vec![]),
            installed,
            Some(&a),
            false,
            &cancel,
        )
        .unwrap();
        let closed_ty = Ty::native_object(nominal(Closed::TARGET.declaration(), vec![]));
        assert_eq!(b.tag::<Closed>(&closed_ty), Ok(0));
        assert!(b.generic(&first).is_none());
        assert_eq!(b.type_token(&Ty::builtin(BuiltinType::U8)), None);
        assert!(a.generic(&stale_only).is_none());

        let rebuilt_first = application(item("Foo"));
        let new = application(item("Bar"));
        let c = link(
            &product(&open, vec![rebuilt_first.clone(), new.clone()]),
            installed,
            Some(&b),
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(c.generic(&rebuilt_first).unwrap().tag, entry.tag);
        assert_eq!(c.generic(&new).unwrap().tag, tentative_tag);
        assert!(c.generic(&stale_only).is_none());

        let d = link(
            &product(&open, vec![stale_only.clone()]),
            installed,
            Some(&c),
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(d.generic(&stale_only).unwrap().tag, 3);
    }

    fn publication_product(element: BuiltinType, literal: &str) -> CompactProgram {
        let string = Ty::builtin(BuiltinType::String);
        let element = Ty::builtin(element);
        let mut draft = product(
            &storage_declaration("Buffer", 1),
            vec![application(element.clone())],
        );
        let module = &mut draft.modules[0];
        let import = &mut module.native_imports[0];
        import.instance.arguments.push(element);
        let id = &import.instance.declaration;
        let parameter = GenericParam {
            owner: id.clone().into(),
            position: 0,
        };
        module.contract.native_declarations.push(NativeDeclaration {
            declaration: id.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: id.name().unwrap().into(),
                    params: vec![],
                    return_type: application(parameter.as_type()),
                    generic_params: vec![parameter],
                    bounds: vec![],
                },
                implementation: CallableImplementation::Native(id.clone()),
                host_policy: None,
                method_policy: Default::default(),
            },
            callable_requirements: vec![],
            concrete_result: None,
        });
        module.constants.push(TypedConstant {
            ty: BuiltinType::String,
            value: ConstantOperand::Str(literal.into()),
        });
        // The only executable loads a literal. No body uses the checked import,
        // so removing its application does not discard a retained Native demand.
        let index = add_body(&mut draft, "literal", string.clone());
        let body = &mut draft.functions[index];
        body.refs.push(SlotType::Value(string));
        emit(
            body,
            Opcode::LoadString,
            Operands::Index { reg: 0, index: 0 },
        );
        emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
        draft
    }

    #[test]
    fn published_gap_reconnects_the_original_tag_and_lane_literal_after_lease_drop() {
        const OLD_LITERAL: &str = "Alice from the retired image 🦀";
        let cancel = CancellationToken::default();
        let mut native = NativeBindings::default();
        native
            .bind_generic_storage::<u32>(&storage_declaration("Buffer", 1), LANES)
            .unwrap();
        let product = verify(publication_product(BuiltinType::String, OLD_LITERAL));
        let identity = product.program().functions[0].identity.clone();
        let first = StagedProgram::link_with_bindings(
            product,
            Bindings {
                native: Some(Arc::new(native)),
                ..Bindings::default()
            },
            &cancel,
        )
        .unwrap();
        let literal_entry = first.bind_named(&identity).unwrap();
        let old_lease = Arc::downgrade(&first.image.code);
        let ty = application(Ty::builtin(BuiltinType::String));
        let layout = first.image.native_storage().generic(&ty).unwrap();
        let tag = layout.tag;
        let shared = Arc::new(SharedProgram::new(first.clone()));
        let mut actor = Vm::actor(shared.clone(), Limits::default());
        let Value::Ref(literal) = actor.run_named(&literal_entry, &[], &cancel).unwrap() else {
            panic!("expected the leased String");
        };
        let original = actor.heap.root_slot(&literal.root).unwrap();
        let owner = actor
            .heap
            .alloc_lane_native(tag, 37u32, &layout.layouts)
            .unwrap();
        drop(first);
        let input = actor.heap.scoped_reserve(1).unwrap();
        // SAFETY: owner was just allocated in this heap and remains rooted.
        // Its input is a literal leased by the actor's lineage.
        let owner_root = unsafe {
            let root = actor.heap.root(owner).unwrap();
            actor.heap.scoped_set(input, original);
            actor
                .heap
                .resize_lanes::<u32>(owner, tag, None, &[Some(1), None], &cancel)
                .unwrap();
            actor
                .heap
                .edit_lane_native::<u32, _>(owner, tag, None, |_, mut lanes| {
                    lanes.push(0, LaneValue::Ref(input))
                })
                .unwrap()
                .unwrap();
            root
        };
        actor.heap.scoped_truncate(input);
        drop(literal);

        let publish = |element, text| {
            let next = shared
                .prepare(&cancel, |_| {
                    Ok(wire_draft(publication_product(element, text)))
                })
                .unwrap();
            shared.publish(next).unwrap();
        };
        publish(BuiltinType::I32, "middle image");
        let middle = shared.snapshot();
        assert!(middle.native_storage().generic(&ty).is_none());
        let other = application(Ty::builtin(BuiltinType::I32));
        let middle_tag = middle.native_storage().generic(&other).unwrap().tag;
        assert_ne!(middle_tag, tag);
        drop(middle);
        drop(actor.run_named(&literal_entry, &[], &cancel).unwrap());
        assert!(
            old_lease.upgrade().is_none(),
            "actor must have released A's actual CodeLease"
        );
        // SAFETY: the actor is idle and the lane owner is still explicitly rooted.
        unsafe { actor.heap.collect(&[]) }.unwrap();

        publish(BuiltinType::String, "last image");
        drop(actor.run_named(&literal_entry, &[], &cancel).unwrap());
        let last = shared.snapshot();
        assert!(last.native_storage().generic(&other).is_none());
        let reconnected = last.native_storage().generic(&ty).unwrap();
        assert_eq!(reconnected.tag, tag);
        let owner = actor.heap.root_slot(&owner_root).unwrap();
        let output = actor.heap.scoped_reserve(1).unwrap();
        // SAFETY: the owner is still rooted and output is an active scoped slot.
        let value = unsafe {
            actor.heap.read_lane_native::<u32, _>(
                owner,
                reconnected.tag,
                None,
                |data, mut lanes| {
                    assert_eq!(*data, 37);
                    lanes.get(0, 0, Some(output))
                },
            )
        }
        .unwrap()
        .unwrap();
        assert_eq!(value, LaneValue::Ref(output));
        let restored = actor.heap.scoped_slot(output);
        assert_eq!(
            restored, original,
            "the lane must hold the original literal, not a copy"
        );
        // SAFETY: the lane edge and the output slot are covered by the adopted lease.
        assert_eq!(unsafe { actor.heap.string(restored) }.unwrap(), OLD_LITERAL);
        actor.heap.scoped_truncate(output);
    }

    #[test]
    fn open_call_tokens_do_not_require_registered_storage() {
        let cancel = CancellationToken::default();
        let scalar = Ty::builtin(BuiltinType::I32);
        let optional = Ty::enumeration(nominal(option_declaration(), vec![scalar.clone()]));
        let program = product(&storage_declaration("Buffer", 1), vec![optional.clone()]);
        let legacy = link(&program, None, None, false, &cancel).unwrap();
        assert_eq!(legacy.type_token(&scalar), None);
        let linked = link(&program, None, None, true, &cancel).unwrap();
        assert_ne!(
            linked.type_token(&scalar).unwrap(),
            linked.type_token(&optional).unwrap()
        );
    }

    #[test]
    fn registration_schema_is_unique_and_lanes_use_the_checked_element_type() {
        let cancel = CancellationToken::default();
        let open = storage_declaration("Buffer", 1);
        let mut bindings = NativeBindings::default();
        assert_eq!(
            bindings.bind_generic_storage::<u32>(&open, &[GenericLane::RingTypeParam(1)]),
            Err(NativeStorageFault::InvalidLaneSchema)
        );
        assert_eq!(
            bindings
                .bind_generic_storage::<u32>(&open, &[GenericLane::Scalar(BuiltinType::String)]),
            Err(NativeStorageFault::InvalidLaneSchema)
        );
        bindings
            .bind_generic_storage::<u32>(
                &open,
                &[
                    GenericLane::RingTypeParam(0),
                    GenericLane::Scalar(BuiltinType::U8),
                ],
            )
            .unwrap();
        assert_eq!(
            bindings.bind_generic_storage::<u64>(&open, &[GenericLane::Scalar(BuiltinType::Bool)]),
            Err(NativeStorageFault::Duplicate)
        );
        let installed = Some(bindings.storage());
        let scalar = application(Ty::builtin(BuiltinType::I32));
        let nested = application(scalar.clone());
        let linked = link(
            &product(&open, vec![nested.clone()]),
            installed,
            None,
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(
            linked.generic(&scalar).unwrap().layouts.as_ref(),
            &[
                LaneLayout::Ring(LaneKind::I32),
                LaneLayout::Prefix(LaneKind::U8)
            ]
        );
        assert_eq!(
            linked.generic(&nested).unwrap().layouts.as_ref(),
            &[
                LaneLayout::Ring(LaneKind::Ref),
                LaneLayout::Prefix(LaneKind::U8)
            ]
        );

        let host = origin()
            .child(DefinitionKind::HostType, "Handle", 0)
            .unwrap();
        let program = product(&open, vec![application(Ty::tuple(vec![Ty::host(host)]))]);
        assert!(matches!(
            link(&program, installed, Some(&linked), false, &cancel),
            Err(LinkError::NativeImport {
                source: NativeLinkFault::Storage(NativeStorageFault::UnsupportedLaneType),
                ..
            })
        ));
    }
}
