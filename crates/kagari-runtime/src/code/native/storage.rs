//! Match each image's Native storage declarations to the immutable installation.

use std::collections::{HashMap, HashSet};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{
    CompactProgram,
    contract::{Layout, Native, ServiceRole, Shape},
};
use kagari_exec::declarations::native::{BufferMethod, NativeStorageLayout, is_buffer_declaration};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{LinkError, ProgramImage, poll},
    native::binding::{
        NativeLinkFault,
        storage::{ManagedStorage, NativeStorageFault},
    },
    vm::native::guard::GuardOperation,
};

impl ProgramImage {
    pub(crate) fn native_storage(&self) -> &ManagedStorage {
        &self.natives.storage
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
    if installed.is_some_and(ManagedStorage::has_buffer) {
        let mut elements = BufferElements::default();
        for import in program.modules.iter().flat_map(|m| &m.native_imports) {
            poll(cancel)?;
            elements.check_import(program, import, linked.has_buffer(), cancel)?;
        }
    }
    Ok(linked)
}

/// Walk only physically stored components in the closed graph. A phantom
/// type argument does not introduce a Host edge into the array.
#[derive(Default)]
pub(super) struct BufferElements<'a> {
    definitions: HashMap<Ty, &'a Layout>,
    indexed: bool,
    pending: Vec<&'a Ty>,
    reached: HashSet<&'a Ty>,
}

impl<'a> BufferElements<'a> {
    /// A patch can add a Buffer application but cannot register a new
    /// storage type. Check only new imports against their resolved layouts.
    pub(super) fn check_import(
        &mut self,
        program: &'a CompactProgram,
        import: &'a Native,
        buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let guard = [
            GuardOperation::Probe,
            GuardOperation::Exclusive,
            GuardOperation::Leave,
        ]
        .iter()
        .any(|operation| operation.matches(import));
        let application = buffer && BufferMethod::for_id(&import.instance.declaration).is_some();
        if !guard && !application {
            return Ok(());
        }
        if !self.indexed {
            for layout in program.modules.iter().flat_map(|m| &m.layouts) {
                poll(cancel)?;
                if matches!(
                    layout.shape,
                    Shape::Structure(_) | Shape::Enumeration { .. }
                ) {
                    self.definitions
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("native storage layouts"))?;
                    self.definitions.insert(layout.ty(), layout);
                }
            }
            self.indexed = true;
        }
        if guard {
            self.check_guard(import)?;
        }
        if application {
            self.check_application(import, cancel)?;
        }
        Ok(())
    }

    /// The sealed adapter addresses scalar zero directly.
    fn check_guard(&self, import: &Native) -> Result<(), LinkError> {
        let receiver = &import.signature.params[0];
        let TyKind::Struct(ty) = receiver.kind() else {
            unreachable!("matched Guard operation")
        };
        if let Some(Layout {
            access: Visibility::Public,
            shape: Shape::Structure(layout),
        }) = self.definitions.get(receiver).copied()
            && matches!(layout.fields.as_slice(), [field] if field.name=="state" && field.mutable
                && field.visibility==Visibility::Private && field.ty==Ty::builtin(BuiltinType::U64))
        {
            return Ok(());
        }
        Err(LinkError::NativeStorage(ty.declaration.clone()))
    }

    fn check_application(
        &mut self,
        import: &'a Native,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let fault = |source| LinkError::NativeImport {
            declaration: import.instance.declaration.clone(),
            source: NativeLinkFault::Storage(source),
        };
        // Every verified Buffer method has exactly the impl's T. Walking the
        // whole import would rediscover even a Buffer named only by a phantom.
        let [item] = import.instance.arguments.as_slice() else {
            return Err(fault(NativeStorageFault::Mismatch));
        };
        self.pending.push(item);
        while let Some(ty) = self.pending.pop() {
            poll(cancel)?;
            if !self.reached.insert(ty) {
                continue;
            }
            match ty.kind() {
                TyKind::Host(_) => return Err(fault(NativeStorageFault::UnsupportedBufferElement)),
                TyKind::Tuple(items) => self.pending.extend(items),
                TyKind::Array(item) | TyKind::Range(item, _) => self.pending.push(item),
                TyKind::NativeObject(nominal) if is_buffer_declaration(&nominal.declaration) => {
                    let item = nominal
                        .single_argument()
                        .ok_or_else(|| fault(NativeStorageFault::Mismatch))?;
                    self.pending.push(item);
                }
                TyKind::Struct(_) | TyKind::ValueStruct(_) | TyKind::Enum(_) => {
                    match self.definitions.get(ty).map(|layout| &layout.shape) {
                        Some(Shape::Structure(s)) => {
                            self.pending.extend(s.fields.iter().map(|f| &f.ty))
                        }
                        Some(Shape::Enumeration { layout, .. }) => self
                            .pending
                            .extend(layout.variants.iter().flat_map(|v| &v.payload)),
                        _ => return Err(fault(NativeStorageFault::Mismatch)),
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
    use kagari_bytecode::{
        patch::{Error, Part, Patch},
        program::contract::Key,
        verify::{Rule, VerifyError, layout::EnumStorage},
    };
    use kagari_exec::{
        declarations::{TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout},
        exec_types::ConcreteFunctionIdentity,
        layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    };
    use kagari_types::{
        callable::Signature,
        scalar::BuiltinType,
        ty::{GenericParam, NominalTy},
    };

    use crate::{
        code::{
            Bindings, StagedProgram,
            patch::Binary,
            tests::{empty_product, verify},
        },
        native::{
            binding::{NativeBindings, ReferenceType, storage::valid_storage},
            bundled::StorageBinding,
            managed::{ManagedType, NativeTarget},
        },
    };

    use super::*;
    use std::{ptr, sync::Arc};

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
    ) -> StagedProgram {
        StagedProgram::link_with_bindings(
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
            .image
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
        assert!(next.directory().unwrap().has_layout(&other));
        let after = next
            .image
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
        let mut bindings = NativeBindings::default();
        let buffer = buffer();
        StorageBinding::buffer()
            .install(&mut bindings, &buffer)
            .unwrap();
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
        let check = |program: &CompactProgram| link(program, Some(bindings.storage()), &cancel);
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
        program.modules[0].layouts[0].access = Visibility::Private;
        assert_eq!(check(&program).err(), invalid());
    }

    #[test]
    fn buffer_applications_reject_host_values_only_at_storage_boundaries() {
        let cancel = CancellationToken::default();
        let buffer = buffer();
        let mut bindings = NativeBindings::default();
        StorageBinding::buffer()
            .install(&mut bindings, &buffer)
            .unwrap();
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
        module.native_imports.push(new_buffer(safe.ty()));
        module.layouts.extend([
            service(&buffer.declaration, vec![safe.ty()], ServiceRole::Storage),
            phantom,
            safe,
            stored,
            wrapper,
            entry,
        ]);
        let installed = Some(bindings.storage());
        link(&program, installed, &cancel).unwrap();
        for item in [
            host.clone(),
            Ty::tuple(vec![Ty::builtin(BuiltinType::I32), Ty::tuple(vec![host])]),
            Ty::structure(nominal(&row, vec![])),
            entry_ty,
        ] {
            program.modules[0].native_imports.push(new_buffer(item));
            assert!(matches!(
                link(&program, installed, &cancel),
                Err(LinkError::NativeImport {
                    declaration,
                    source: NativeLinkFault::Storage(NativeStorageFault::UnsupportedBufferElement),
                }) if declaration == id
            ));
            program.modules[0].native_imports.pop();
        }
    }
}
