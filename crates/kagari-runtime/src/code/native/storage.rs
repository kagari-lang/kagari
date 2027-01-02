//! Match each image's Native storage declarations to the immutable installation.

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{
    CompactProgram,
    contract::{Native, ServiceRole, Shape},
};
use kagari_exec::declarations::native::NativeStorageLayout;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{LinkError, Revision, poll},
    native::binding::storage::ManagedStorage,
};

impl Revision {
    pub(crate) fn native_storage(&self) -> &ManagedStorage {
        &self.code.natives.storage
    }
}

pub(super) fn link(
    program: &CompactProgram,
    installed: Option<&ManagedStorage>,
    cancel: &CancellationToken,
) -> Result<ManagedStorage, LinkError> {
    poll(cancel)?;
    let mut linked = ManagedStorage::default();
    for layout in program.modules.iter().flat_map(|m| &m.layouts) {
        poll(cancel)?;
        match &layout.shape {
            Shape::Service { ty, role, .. } if *role != ServiceRole::Host => {
                let TyKind::NativeObject(item) = ty.kind() else {
                    unreachable!("verified service")
                };
                let id = &item.declaration;
                let fault = || LinkError::NativeStorage(id.clone());
                if layout.native_storage().ok_or_else(fault)? == NativeStorageLayout::Opaque {
                    linked
                        .link_type(installed.ok_or_else(fault)?, id.clone())
                        .map_err(|_| fault())?;
                }
            }
            _ => {}
        }
    }
    Ok(linked)
}

/// The installed Guard adapter addresses scalar zero directly. Only its
/// canonical receiver needs a physical check beyond Compact layout closure.
pub(super) fn check_guard(
    program: &CompactProgram,
    import: &Native,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let TyKind::Struct(receiver) = import.signature.params[0].kind() else {
        unreachable!("matched Guard operation")
    };
    for module in &program.modules {
        poll(cancel)?;
        if module.identity != *receiver.declaration.module() {
            continue;
        }
        for layout in &module.layouts {
            poll(cancel)?;
            let Shape::Structure(item) = &layout.shape else {
                continue;
            };
            if item.declaration == receiver.declaration
                && item.arguments == receiver.arguments
                && !item.is_value
                && layout.access == Visibility::Public
                && matches!(item.fields.as_slice(), [field] if field.name == "state" && field.mutable
                    && field.visibility == Visibility::Private && field.ty == Ty::builtin(BuiltinType::U64))
            {
                return Ok(());
            }
        }
        break;
    }
    Err(LinkError::NativeStorage(receiver.declaration.clone()))
}

#[cfg(test)]
mod tests {
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_bytecode::{
        patch::{Error, Part, Patch},
        program::contract::{Key, Layout},
        verify::{Rule, VerifyError, layout::EnumStorage},
    };
    use kagari_exec::{
        declarations::{
            FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
            callable::CallableImplementation, native::NativeStorageLayout,
        },
        exec_types::ConcreteFunctionIdentity,
        heap::ArrayKind,
        layout::{
            EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout, storage::StorageLayouts,
        },
    };
    use kagari_types::{
        callable::Signature,
        declaration::{FnSignatureCore, Param},
        scalar::BuiltinType,
        ty::{GenericParam, NominalTy},
    };

    use crate::{
        code::{
            Bindings, Published,
            aggregate::AggregateContracts,
            interfaces::InterfaceLink,
            native::{AdmittedNatives, NativeProviders, NativeTargets},
            patch::Binary,
            tests::{empty_product, verify},
        },
        native::{
            binding::{
                NativeBindings, NativeInvoker, NativeLinkFault, Operation, PreparedNativeResult,
                PreparedRefResult, ReferenceType, ResultEncoding,
                storage::{NativeStorageFault, valid_storage},
            },
            bundled::{CompactProviders, StorageBinding},
            managed::{ManagedType, NativeTarget},
        },
    };

    use super::*;
    use std::{collections::HashSet, ptr, sync::Arc};

    crate::native_data! {
        struct Closed {}
    }

    impl ManagedType for Closed {
        const TARGET: NativeTarget = NativeTarget::new("storage-link", &[], "Closed");
    }

    crate::native_data! {
        struct Absent {}
    }

    impl ManagedType for Absent {
        const TARGET: NativeTarget = NativeTarget::new("storage-link", &[], "Absent");
    }

    fn service(declaration: &DefinitionId, arguments: Vec<Ty>, role: ServiceRole) -> Layout {
        let binding = Key {
            owner: declaration.module().clone(),
            symbol: declaration.name().unwrap().into(),
            arguments: arguments.clone(),
        };
        Layout {
            access: Visibility::Public,
            shape: Shape::Service {
                ty: Ty::native_object(nominal(declaration, arguments)),
                binding,
                role,
            },
        }
    }

    fn opaque(declaration: DefinitionId) -> TypeDeclaration {
        TypeDeclaration {
            definition: TypeDef {
                name: declaration.name().unwrap().into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
            declaration,
        }
    }

    fn buffer() -> TypeDeclaration {
        let mut ty = opaque(StorageBinding::buffer().declaration().clone());
        ty.definition.generic_params.push(GenericParam {
            owner: ty.declaration.clone().into(),
            position: 0,
        });
        ty
    }

    fn application(buffer: &TypeDeclaration, item: Ty) -> Ty {
        Ty::native_object(NominalTy {
            declaration: buffer.declaration.clone(),
            arguments: vec![item],
            associated_types: Default::default(),
        })
    }

    fn install(
        program: CompactProgram,
        bindings: NativeBindings,
        cancel: &CancellationToken,
    ) -> Published {
        Published::link_with_bindings(
            verify(program),
            Bindings {
                native: Some(Arc::new(bindings)),
                ..Default::default()
            },
            cancel,
        )
        .unwrap()
    }

    #[test]
    fn patch_cannot_redeclare_an_installed_service_to_change_role_or_binding() {
        let cancel = CancellationToken::default();
        let declaration = Closed::TARGET.declaration();
        let owner = declaration.module().clone();
        let mut program = empty_product("storage-link");
        program.modules[0].identity = owner.clone();
        let original = service(&declaration, vec![], ServiceRole::Traced);
        program.modules[0].layouts.push(original.clone());
        let mut bindings = NativeBindings::default();
        bindings
            .bind_storage::<Closed>(&opaque(declaration))
            .unwrap();
        let base = install(program, bindings, &cancel);
        let authority = Binary {
            base: &base,
            owners: &HashSet::from([owner.clone()]),
        };
        for change_role in [true, false] {
            let mut part = Part::new(owner.clone());
            let mut layout = original.clone();
            let Shape::Service { binding, role, .. } = &mut layout.shape else {
                unreachable!()
            };
            if change_role {
                *role = ServiceRole::Storage;
            } else {
                binding.symbol = "Other".into();
            }
            part.module.layouts.push(layout);
            let patch = Patch {
                modules: vec![part],
                ..Patch::default()
            };
            assert!(matches!(
                base.directory()
                    .unwrap()
                    .verify(patch, &authority, false, &cancel),
                Err(Error::Verify(VerifyError::InvalidProduct {
                    rule: Rule::Update,
                    reason: "installed layout or new service",
                    ..
                }))
            ));
        }
    }

    #[test]
    fn patch_resolves_buffer_variant_to_its_installed_storage() {
        let cancel = CancellationToken::default();
        let mut program = empty_product("carrier");
        let buffer = buffer();
        let owner = buffer.declaration.module().clone();
        program.modules[0].identity = owner.clone();
        let item = Ty::builtin(BuiltinType::I32);
        program.modules[0].layouts.push(service(
            &buffer.declaration,
            vec![item.clone()],
            ServiceRole::Storage,
        ));
        let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
        let choice = root.child(DefinitionKind::Enum, "Choice", 0).unwrap();
        let layout = Layout {
            access: Visibility::Public,
            shape: Shape::Enumeration {
                layout: EnumLayout {
                    declaration: choice.clone(),
                    arguments: vec![],
                    variants: vec![EnumVariantLayout {
                        shape: Default::default(),
                        declaration: choice.child(DefinitionKind::Variant, "Data", 0).unwrap(),
                        payload: vec![application(&buffer, item)],
                    }],
                },
                units: vec![false],
            },
        };
        let ty = layout.ty();
        program.modules[0].layouts.push(layout);
        let mut bindings = NativeBindings::default();
        StorageBinding::buffer()
            .install(&mut bindings, &buffer)
            .unwrap();
        let base = install(program, bindings, &cancel);
        let before = base
            .revision
            .code
            .descriptors
            .aggregates
            .enumeration(&ty)
            .unwrap();
        assert_eq!(
            before.storage,
            EnumStorage::Direct(0).for_root_bits(usize::BITS)
        );

        let mut part = Part::new(owner.clone());
        part.module.enumerations.push(ty.clone());
        let added = service(
            &buffer.declaration,
            vec![Ty::builtin(BuiltinType::Bool)],
            ServiceRole::Storage,
        );
        let other = added.ty();
        part.module.layouts.push(added);
        let mut patch = Patch {
            modules: vec![part],
            ..Patch::default()
        };
        let directory = base.directory().unwrap();
        let authority = Binary {
            base: &base,
            owners: &HashSet::from([owner]),
        };
        let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
        assert!(matches!(
            directory.verify_bytes(&bytes, &authority, false, &cancel),
            Err(Error::Verify(VerifyError::InvalidProduct {
                rule: Rule::Update,
                reason: "installed layout or new service",
                ..
            }))
        ));
        let mut wrong = patch.clone();
        let Shape::Service { role, .. } = &mut wrong.modules[0].module.layouts[0].shape else {
            unreachable!()
        };
        *role = ServiceRole::Traced;
        assert!(matches!(
            directory.verify(wrong, &authority, true, &cancel),
            Err(Error::Verify(VerifyError::InvalidProduct {
                rule: Rule::Update,
                reason: "installed layout or new service",
                ..
            }))
        ));
        let Shape::Service { binding, .. } = &mut patch.modules[0].module.layouts[0].shape else {
            unreachable!()
        };
        binding.arguments[0] = Ty::builtin(BuiltinType::I32);
        assert!(matches!(
            directory.verify(patch, &authority, true, &cancel),
            Err(Error::Verify(VerifyError::InvalidProduct {
                rule: Rule::Update,
                reason: "installed layout or new service",
                ..
            }))
        ));
        let next = authority.prepare(&bytes, &cancel).unwrap();
        assert!(next.next.directory().unwrap().has_layout(&other));
        let after = next
            .next
            .revision
            .code
            .descriptors
            .aggregates
            .enumeration(&ty)
            .unwrap();
        assert!(ptr::eq(before, after));
    }

    #[test]
    fn only_sealed_buffer_storage_can_coexist_with_concrete_payloads() {
        let cancel = CancellationToken::default();
        let buffer = buffer();
        let closed = opaque(Closed::TARGET.declaration());
        let mut bindings = NativeBindings::default();
        assert!(!valid_storage(&buffer, &cancel));
        let mut impostor = opaque(NativeTarget::new("storage-link", &[], "Buffer").declaration());
        impostor.definition.generic_params.push(GenericParam {
            owner: impostor.declaration.clone().into(),
            position: 0,
        });
        assert_eq!(
            StorageBinding::buffer().install(&mut bindings, &impostor),
            Err(NativeStorageFault::Mismatch)
        );
        assert!(!valid_storage(&impostor, &cancel));
        assert_eq!(
            StorageBinding::buffer().install(&mut bindings, &opaque(buffer.declaration.clone())),
            Err(NativeStorageFault::InvalidContract)
        );
        StorageBinding::buffer()
            .install(&mut bindings, &buffer)
            .unwrap();
        assert_eq!(
            StorageBinding::buffer().install(&mut bindings, &buffer),
            Err(NativeStorageFault::Duplicate)
        );
        bindings
            .bind_storage::<Absent>(&opaque(Absent::TARGET.declaration()))
            .unwrap();
        bindings.bind_storage::<Closed>(&closed).unwrap();
        let mut program = empty_product("storage-link");
        let module = &mut program.modules[0];
        module.identity = closed.declaration.module().clone();
        module
            .layouts
            .push(service(&closed.declaration, vec![], ServiceRole::Traced));
        let installed = Some(bindings.storage());
        let linked = link(&program, installed, &cancel).unwrap();
        assert!(!linked.has_buffer());
        assert_eq!(linked.payload_type::<Absent>(), None);
        assert_eq!(linked.payload_type::<Closed>(), Some(Closed::ty()));
        assert_eq!(
            linked.tag::<Absent>(&Absent::ty()),
            Err(NativeStorageFault::Missing)
        );
        // The absent payload reserves zero; Buffer consumes no tag.
        assert_eq!(linked.tag::<Closed>(&Closed::ty()), Ok(1));
        let mut alloc = empty_product("buffer").modules.remove(0);
        alloc.identity = buffer.declaration.module().clone();
        alloc.layouts.push(service(
            &buffer.declaration,
            vec![Ty::builtin(BuiltinType::String)],
            ServiceRole::Storage,
        ));
        program.modules.push(alloc);
        let linked = link(&program, installed, &cancel).unwrap();
        assert!(linked.has_buffer());
        let words = application(&buffer, Ty::builtin(BuiltinType::String));
        assert_eq!(
            linked.tag::<Closed>(&words),
            Err(NativeStorageFault::Missing)
        );
        assert_eq!(
            linked.payload_tags(&[words, Closed::ty()]).as_ref(),
            &[None, Some(1)]
        );
    }

    fn import(id: DefinitionId, params: Vec<Ty>, result: Ty) -> Native {
        Native {
            receiver_access: None,
            result_adapter: None,
            instance: ConcreteFunctionIdentity {
                declaration: id.clone(),
                arguments: vec![],
                generated: None,
            },
            access: Visibility::Public,
            signature: Signature { params, result },
            callbacks: vec![],
        }
    }

    fn structure(id: &DefinitionId, args: Vec<Ty>, name: &str, ty: Ty, is_value: bool) -> Layout {
        Layout {
            access: Visibility::Public,
            shape: Shape::Structure(StructLayout {
                is_value,
                declaration: id.clone(),
                arguments: args,
                fields: vec![StructFieldLayout {
                    declaration: id.child(DefinitionKind::Field, name, 0).unwrap(),
                    name: name.into(),
                    ty,
                    mutable: !is_value,
                    visibility: Visibility::Private,
                }],
            }),
        }
    }

    fn nominal(declaration: &DefinitionId, arguments: Vec<Ty>) -> NominalTy {
        NominalTy {
            declaration: declaration.clone(),
            arguments,
            associated_types: Default::default(),
        }
    }

    #[test]
    fn guard_import_requires_public_contract_and_exact_concrete_layout() {
        let cancel = CancellationToken::default();
        let bindings = CompactProviders::core(&cancel).unwrap().into_native();
        let buffer = buffer();
        let mut program = empty_product("guard");
        let module = &mut program.modules[0];
        module.identity = buffer.declaration.module().clone();
        let root = DefinitionId::root(module.identity.clone()).unwrap();
        let guard = root.child(DefinitionKind::Struct, "Guard", 0).unwrap();
        let probe = root
            .child(DefinitionKind::Impl, "", 1)
            .unwrap()
            .child(DefinitionKind::Method, "probe", 0)
            .unwrap();
        module.native_imports.push(import(
            probe,
            vec![Ty::structure(nominal(&guard, vec![]))],
            Ty::builtin(BuiltinType::Unit),
        ));
        let check = |program: &CompactProgram| admit(program, &bindings);
        let invalid = || Some(LinkError::NativeStorage(guard.clone()));
        assert_eq!(check(&program).err(), invalid());
        program.modules[0].layouts.push(structure(
            &guard,
            vec![],
            "state",
            Ty::builtin(BuiltinType::U64),
            false,
        ));
        check(&program).unwrap();
        let Shape::Structure(layout) = &mut program.modules[0].layouts[0].shape else {
            unreachable!()
        };
        layout.fields[0].mutable = false;
        assert_eq!(check(&program).err(), invalid());
        let Shape::Structure(layout) = &mut program.modules[0].layouts[0].shape else {
            unreachable!()
        };
        layout.fields[0].mutable = true;
        layout.fields[0].ty = Ty::builtin(BuiltinType::I64);
        assert_eq!(check(&program).err(), invalid());
        let Shape::Structure(layout) = &mut program.modules[0].layouts[0].shape else {
            unreachable!()
        };
        layout.fields[0].ty = Ty::builtin(BuiltinType::U64);
        program.modules[0].layouts[0].access = Visibility::Private;
        assert_eq!(check(&program).err(), invalid());
    }

    fn admit(
        program: &CompactProgram,
        bindings: &NativeBindings,
    ) -> Result<AdmittedNatives, LinkError> {
        let cancel = CancellationToken::default();
        let providers = NativeProviders::link(program, Some(bindings), &cancel)?;
        let interfaces = InterfaceLink::new(&program.modules, &[vec![]], &[], &cancel)?;
        let aggregates = AggregateContracts::default();
        let layouts = StorageLayouts::default();
        let targets =
            NativeTargets::new(program, &[], &interfaces, &aggregates, &layouts, &cancel)?;
        AdmittedNatives::link(program, providers, &targets, &cancel)
    }

    #[test]
    fn sealed_storage_moves_host_elements_in_managed_slots() {
        let mut program = empty_product("storage-link");
        let module = &mut program.modules[0];
        let root = DefinitionId::root(module.identity.clone()).unwrap();
        let host = Ty::host(root.child(DefinitionKind::HostType, "Ticket", 0).unwrap());
        let buffer = buffer();
        let alloc = DefinitionId::root(buffer.declaration.module().clone()).unwrap();
        let core =
            DefinitionId::root(ModuleIdentity::new("kagari-core", ["array"]).unwrap()).unwrap();
        let method = |owner: &DefinitionId, ordinal, name: &str, params, result| {
            let id = owner
                .child(DefinitionKind::Impl, "", ordinal)
                .unwrap()
                .child(DefinitionKind::Method, name, 0)
                .unwrap();
            let mut call = import(id, params, result);
            call.instance.arguments.push(host.clone());
            call
        };
        let buf = application(&buffer, host.clone());
        let array = Ty::array(Box::new(host.clone()));
        let u = Ty::builtin(BuiltinType::U64);
        let unit = Ty::builtin(BuiltinType::Unit);
        module.layouts.push(service(
            &buffer.declaration,
            vec![host.clone()],
            ServiceRole::Storage,
        ));
        module.native_imports = vec![
            method(
                &alloc,
                0,
                "read",
                vec![buf.clone(), u.clone()],
                host.clone(),
            ),
            method(
                &core,
                1,
                "index",
                vec![array.clone(), u.clone()],
                host.clone(),
            ),
            method(
                &alloc,
                0,
                "write",
                vec![buf.clone(), u.clone(), host.clone()],
                unit.clone(),
            ),
            method(
                &alloc,
                0,
                "fill",
                vec![buf.clone(), u.clone(), u.clone(), host.clone()],
                unit.clone(),
            ),
            method(
                &alloc,
                0,
                "shift_right",
                vec![buf, u.clone(), u, host.clone()],
                unit.clone(),
            ),
            method(&core, 0, "fill", vec![array, host.clone()], unit),
        ];
        let bindings = CompactProviders::core(&CancellationToken::default())
            .unwrap()
            .into_native();
        let linked = admit(&program, &bindings).unwrap();
        let [read, index, write, range, shift, fill] = linked.imports[0].as_ref() else {
            panic!("expected all six storage imports");
        };
        let linked_call = |slot: &u32, counts| {
            let call = linked.dispatch.get(*slot);
            let storage = match call.invoker {
                NativeInvoker::Array(array) => array.storage,
                NativeInvoker::Buffer(buffer) => buffer.storage,
                _ => panic!("expected a sealed storage adapter"),
            };
            assert_eq!(storage.physical(), ArrayKind::Ref);
            assert_eq!(call.argument_counts, counts);
            assert!(call.payload_tags.is_empty());
            call
        };
        for slot in [read, index] {
            let call = linked_call(slot, [1, 1]);
            assert!(matches!(
                &call.result,
                PreparedNativeResult::Ref {
                    encoding: PreparedRefResult::Direct(ty),
                    vtable: None,
                } if ty == &host
            ));
        }
        for (slot, counts) in [
            (write, [2, 1]),
            (range, [2, 2]),
            (shift, [2, 2]),
            (fill, [2, 0]),
        ] {
            let call = linked_call(slot, counts);
            assert_eq!(call.signature.params.last(), Some(&host));
            assert!(matches!(call.result, PreparedNativeResult::Unit));
        }

        let read = &mut program.modules[0].native_imports[0];
        read.signature.result = Ty::builtin(BuiltinType::String);
        let declaration = read.instance.declaration.clone();
        assert_eq!(
            admit(&program, &bindings).err(),
            Some(LinkError::NativeImport {
                declaration,
                source: NativeLinkFault::Mismatch,
            })
        );
    }

    #[test]
    fn matching_array_signatures_do_not_authorize_external_host_carriers() {
        let mut program = empty_product("external");
        let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
        let host = Ty::host(root.child(DefinitionKind::HostType, "Ticket", 0).unwrap());
        let array = Ty::array(Box::new(host.clone()));
        for (name, params, result) in [
            (
                "index",
                vec![array.clone(), Ty::builtin(BuiltinType::U64)],
                host.clone(),
            ),
            ("fill", vec![array, host], Ty::builtin(BuiltinType::Unit)),
        ] {
            let id = root.child(DefinitionKind::Function, name, 0).unwrap();
            let call = import(id.clone(), params, result);
            let declaration = NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: name.into(),
                        params: call
                            .signature
                            .params
                            .iter()
                            .enumerate()
                            .map(|(i, ty)| Param {
                                name: format!("arg{i}"),
                                ty: ty.clone(),
                                mutable: false,
                            })
                            .collect(),
                        generic_params: vec![],
                        bounds: vec![],
                        return_type: call.signature.result.clone(),
                    },
                    implementation: CallableImplementation::Native(id.clone()),
                    host_policy: None,
                    method_policy: Default::default(),
                },
                callable_requirements: vec![],
                concrete_result: None,
            };
            let operation = Operation::bound(
                call.signature.clone(),
                Arc::new(|_, _| unreachable!()),
                ResultEncoding::Direct,
            );
            let mut bindings = NativeBindings::default();
            bindings.bind_operation(declaration, operation).unwrap();
            program.modules[0].native_imports = vec![call];
            assert_eq!(
                admit(&program, &bindings).err(),
                Some(LinkError::NativeImport {
                    declaration: id,
                    source: NativeLinkFault::Mismatch,
                })
            );
        }
    }

    #[test]
    fn verified_buffers_allow_recursive_phantom_and_stored_host_edges() {
        let cancel = CancellationToken::default();
        let buffer = buffer();
        let bindings = CompactProviders::core(&cancel).unwrap().into_native();
        let mut program = empty_product("buffer");
        let module = &mut program.modules[0];
        module.identity = buffer.declaration.module().clone();
        let root = DefinitionId::root(module.identity.clone()).unwrap();
        let host = Ty::host(root.child(DefinitionKind::HostType, "Ticket", 0).unwrap());
        let id = root
            .child(DefinitionKind::Impl, "", 0)
            .unwrap()
            .child(DefinitionKind::Method, "new", 0)
            .unwrap();
        let new_buffer = |item: Ty| {
            let mut call = import(
                id.clone(),
                vec![Ty::builtin(BuiltinType::U64)],
                application(&buffer, item.clone()),
            );
            call.instance.arguments.push(item);
            call
        };
        let marker = root.child(DefinitionKind::Struct, "Marker", 0).unwrap();
        let unused = Ty::tuple(vec![host.clone(), application(&buffer, host.clone())]);
        let phantom = structure(
            &marker,
            vec![unused],
            "value",
            Ty::builtin(BuiltinType::U32),
            true,
        );
        let choice = root.child(DefinitionKind::Enum, "Choice", 0).unwrap();
        let recursive = |item: Ty| {
            let ty = Ty::enumeration(nominal(&choice, vec![item.clone()]));
            let variants = [("Next", ty), ("Leaf", item.clone())]
                .map(|(name, t)| EnumVariantLayout {
                    shape: Default::default(),
                    declaration: choice.child(DefinitionKind::Variant, name, 0).unwrap(),
                    payload: vec![t],
                })
                .into();
            Layout {
                access: Visibility::Public,
                shape: Shape::Enumeration {
                    layout: EnumLayout {
                        declaration: choice.clone(),
                        arguments: vec![item],
                        variants,
                    },
                    units: vec![false, false],
                },
            }
        };
        let safe = recursive(phantom.ty());
        let stored = recursive(Ty::tuple(vec![host.clone()]));
        let row = root.child(DefinitionKind::Struct, "Row", 0).unwrap();
        let wrapper = structure(&row, vec![], "stored", stored.ty(), false);
        let product = root.child(DefinitionKind::Struct, "Entry", 0).unwrap();
        let entry = structure(&product, vec![], "stored", stored.ty(), true);
        let entry_ty = entry.ty();
        let safe_ty = safe.ty();
        module.layouts.extend([
            Layout {
                access: Visibility::Public,
                shape: Shape::Service {
                    ty: host.clone(),
                    role: ServiceRole::Host,
                    binding: Key {
                        owner: module.identity.clone(),
                        symbol: "Ticket".into(),
                        arguments: vec![],
                    },
                },
            },
            phantom,
            safe,
            stored,
            wrapper,
            entry,
        ]);
        for item in [
            safe_ty,
            host.clone(),
            Ty::tuple(vec![Ty::builtin(BuiltinType::I32), Ty::tuple(vec![host])]),
            Ty::structure(nominal(&row, vec![])),
            entry_ty,
        ] {
            module.layouts.push(service(
                &buffer.declaration,
                vec![item.clone()],
                ServiceRole::Storage,
            ));
            module.native_imports.push(new_buffer(item));
        }
        let verified = verify(program);
        let admitted = admit(verified.program(), &bindings).unwrap();
        assert_eq!(admitted.imports[0].len(), 5);
    }
}
