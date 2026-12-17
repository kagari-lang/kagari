//! Match each image's Native storage declarations to the immutable installation.

use std::collections::{HashMap, HashSet};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::program::CompactProgram;
use kagari_exec::{
    declarations::{
        TypeDef, TypeDefKind,
        native::{BufferMethod, is_buffer_declaration},
    },
    exec_types::{PublicItem, verify::private_types::struct_matches},
    layout::storage::PackedEnumTemplate,
    native_import::NativeImport,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    code::{LinkError, ProgramImage, poll, reload::ReloadPlan},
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
    let Some(installed) = installed.filter(|storage| !storage.is_empty()) else {
        return Ok(linked);
    };
    let mut elements = BufferElements::default();
    link_declarations(&mut linked, program, installed, &mut elements, cancel)?;
    if installed.has_buffer() {
        let mut guard_checked = false;
        for import in program
            .modules
            .iter()
            .flat_map(|module| &module.native_imports)
        {
            poll(cancel)?;
            if !guard_checked
                && [
                    GuardOperation::Probe,
                    GuardOperation::Exclusive,
                    GuardOperation::Leave,
                ]
                .iter()
                .any(|operation| operation.matches(import))
            {
                check_guard(program, import, cancel)?;
                guard_checked = true;
            }
            if linked.has_buffer() && BufferMethod::for_id(&import.instance.declaration).is_some() {
                elements.check_application(import, cancel)?;
                let item = &import.instance.arguments[0];
                if let TyKind::Enum(application) = item.kind()
                    && !linked.buffer_enums.contains_key(item)
                {
                    // Storage depends on the admitted declaration even when
                    // this module only constructs an empty Buffer. Never infer
                    // the stride from reachable MakeEnum operations.
                    let layout = if cfg!(target_pointer_width = "64") {
                        elements.definitions[&application.declaration]
                            .template
                            .as_ref()
                            .and_then(|template| template.for_application(application))
                    } else {
                        None
                    };
                    linked.buffer_enums.insert(item.clone(), layout);
                }
            }
        }
    }
    Ok(linked)
}

// A declaration freezes variant order and payload types through gaps
// in usage. Compare live applications across different methods, owners
// and import positions using the same relocation as aggregate contracts.
pub(super) fn check_reload(
    previous: &ManagedStorage,
    current: &ManagedStorage,
    plan: &ReloadPlan,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    if previous.buffer_enums.is_empty() || current.buffer_enums.is_empty() {
        return Ok(());
    }
    let mut next = HashMap::new();
    for (ty, &layout) in &current.buffer_enums {
        poll(cancel)?;
        let key = plan.candidate.normalize(ty, cancel)?;
        if next.insert(key, layout).is_some() {
            let TyKind::Enum(app) = ty.kind() else {
                unreachable!()
            };
            return Err(LinkError::IncompatibleAggregateLayout(
                app.declaration.clone(),
            ));
        }
    }
    for (ty, old) in &previous.buffer_enums {
        poll(cancel)?;
        let key = plan.previous.normalize(ty, cancel)?;
        if next.get(&key).is_some_and(|new| new != old) {
            let TyKind::Enum(app) = ty.kind() else {
                unreachable!()
            };
            return Err(LinkError::IncompatibleAggregateLayout(
                app.declaration.clone(),
            ));
        }
    }
    Ok(())
}

fn link_declarations<'a>(
    storage: &mut ManagedStorage,
    program: &'a CompactProgram,
    installed: &ManagedStorage,
    elements: &mut BufferElements<'a>,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut link_type = |id: DefinitionId, definition: &'a TypeDef| {
        match definition.kind {
            TypeDefKind::NativeStorage(_) => storage
                .link_type(installed, id.clone(), definition)
                .map_err(|_| LinkError::NativeStorage(id))?,
            TypeDefKind::Struct | TypeDefKind::Enum if installed.has_buffer() => {
                elements.definitions.insert(
                    id,
                    Aggregate {
                        definition,
                        visited: false,
                        template: None,
                    },
                );
            }
            _ => {}
        }
        Ok::<_, LinkError>(())
    };
    for module in &program.modules {
        poll(cancel)?;
        for item in &module.contract.public_items {
            poll(cancel)?;
            if let PublicItem::Type(definition) = item
                && (matches!(definition.kind, TypeDefKind::NativeStorage(_))
                    || installed.has_buffer()
                        && matches!(definition.kind, TypeDefKind::Struct | TypeDefKind::Enum))
            {
                let id = DefinitionId::root(module.identity.clone())
                    .and_then(|owner| {
                        owner.child(definition.kind.definition_kind(), &definition.name, 0)
                    })
                    .expect("verified public type identity");
                link_type(id, definition)?;
            }
        }
        for ty in &module.contract.private_types {
            poll(cancel)?;
            link_type(ty.declaration.clone(), &ty.definition)?;
        }
    }
    Ok(())
}

/// The adapter accesses scalar zero directly. A matching receiver alone proves
/// neither public ownership nor the existence of this exact physical layout.
fn check_guard(
    program: &CompactProgram,
    import: &NativeImport,
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let TyKind::Struct(receiver) = import.signature.params[0].kind() else {
        unreachable!("matched Guard operation")
    };
    let id = &receiver.declaration;
    let invalid = || LinkError::NativeStorage(id.clone());
    let mut declaration = None;
    let mut layout = None;
    for module in &program.modules {
        poll(cancel)?;
        if &module.identity == id.module() {
            for item in &module.contract.public_items {
                poll(cancel)?;
                if let PublicItem::Type(ty) = item
                    && ty.name == "Guard"
                {
                    declaration = Some(ty);
                }
            }
        }
        for candidate in &module.structures {
            poll(cancel)?;
            if &candidate.declaration == id && candidate.arguments.is_empty() {
                layout = Some(candidate);
            }
        }
    }
    let definition = declaration.ok_or_else(invalid)?;
    let layout = layout.ok_or_else(invalid)?;
    if !definition.generic_params.is_empty()
        || !matches!(definition.fields.as_slice(), [field] if field.name == "state"
            && field.mutable && field.visibility == Visibility::Private
            && field.ty == Ty::builtin(BuiltinType::U64))
        || !struct_matches(layout, definition, cancel)
    {
        poll(cancel)?;
        return Err(invalid());
    }
    Ok(())
}

/// Only paths that physically store a parameter propagate Host containment.
/// Index declarations, not just emitted layouts: an empty Buffer<Row<T>> may
/// be constructed in a program that never constructs a Row.
#[derive(Default)]
struct BufferElements<'a> {
    definitions: HashMap<DefinitionId, Aggregate<'a>>,
    pending: Vec<&'a Ty>,
    reached: HashSet<&'a Ty>,
    parameters: HashMap<&'a GenericParam, ParameterUses<'a>>,
}

struct Aggregate<'a> {
    definition: &'a TypeDef,
    visited: bool,
    template: Option<PackedEnumTemplate<'a>>,
}

#[derive(Default)]
struct ParameterUses<'a> {
    stored: bool,
    arguments: Vec<&'a Ty>,
}

impl<'a> BufferElements<'a> {
    fn check_application(
        &mut self,
        import: &'a NativeImport,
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
                TyKind::Struct(nominal) | TyKind::Enum(nominal) => {
                    self.follow_aggregate(nominal, &import.instance.declaration, cancel)?;
                }
                TyKind::Parameter(parameter) => {
                    let uses = self.parameters.entry(parameter).or_default();
                    uses.stored = true;
                    self.pending.append(&mut uses.arguments);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn follow_aggregate(
        &mut self,
        nominal: &'a NominalTy,
        import: &DefinitionId,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let aggregate = self
            .definitions
            .get_mut(&nominal.declaration)
            .filter(|entry| entry.definition.generic_params.len() == nominal.arguments.len())
            .ok_or_else(|| LinkError::NativeImport {
                declaration: import.clone(),
                source: NativeLinkFault::Storage(NativeStorageFault::Mismatch),
            })?;
        let definition = aggregate.definition;
        // Record each application, but walk the declaration only once. Expanding
        // recursive fields such as Node<(T, T)> by substitution need not terminate.
        for (param, arg) in definition.generic_params.iter().zip(&nominal.arguments) {
            poll(cancel)?;
            let uses = self.parameters.entry(param).or_default();
            if uses.stored {
                self.pending.push(arg);
            } else {
                uses.arguments.push(arg);
            }
        }
        if !aggregate.visited {
            aggregate.visited = true;
            for field in &definition.fields {
                poll(cancel)?;
                self.pending.push(&field.ty);
            }
            aggregate.template = PackedEnumTemplate::inspect(definition, cancel, |payload| {
                self.pending.extend(payload);
            })
            .map_err(|_| LinkError::Cancelled)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::identity::DefinitionKind;
    use kagari_exec::{
        declarations::{FieldDef, TypeDeclaration, native::NativeStorageLayout},
        exec_types::ConcreteFunctionIdentity,
        layout::{StructFieldLayout, StructLayout},
    };
    use kagari_types::{callable::Signature, declaration::VariantDef, scalar::BuiltinType};

    use crate::{
        code::tests::empty_product,
        native::{
            binding::{NativeBindings, ReferenceType, storage::valid_storage},
            bundled::StorageBinding,
            managed::{ManagedType, NativeTarget},
        },
    };

    use super::*;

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
        module.contract.private_types.push(closed);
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
        alloc
            .contract
            .public_items
            .push(PublicItem::Type(buffer.definition.clone()));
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

    fn import(id: DefinitionId, params: Vec<Ty>, result: Ty) -> NativeImport {
        NativeImport {
            receiver_access: None,
            result_adapter: None,
            instance: ConcreteFunctionIdentity {
                declaration: id.clone(),
                arguments: vec![],
                generated: None,
            },
            binding: id,
            signature: Signature { params, result },
            requirements: vec![],
            callables: vec![],
        }
    }

    fn field(name: &str, ty: Ty) -> FieldDef {
        FieldDef {
            name: name.into(),
            ty,
            mutable: true,
            visibility: Visibility::Private,
            host_policy: None,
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
        let state = field("state", Ty::builtin(BuiltinType::U64));
        let check = |program: &CompactProgram| link(program, Some(bindings.storage()), &cancel);
        let invalid = || Some(LinkError::NativeStorage(guard.clone()));
        let mut contract = opaque(guard.clone()).definition;
        contract.kind = TypeDefKind::Struct;
        contract.fields.push(state.clone());
        module
            .contract
            .public_items
            .push(PublicItem::Type(contract));
        assert_eq!(check(&program).err(), invalid());
        program.modules[0].structures.push(StructLayout {
            declaration: guard.clone(),
            arguments: vec![],
            fields: vec![StructFieldLayout {
                declaration: guard.child(DefinitionKind::Field, "state", 0).unwrap(),
                name: state.name,
                ty: state.ty,
                mutable: state.mutable,
                visibility: state.visibility,
            }],
        });
        check(&program).unwrap();
        program.modules[0].structures[0].fields[0].mutable = false;
        assert_eq!(check(&program).err(), invalid());
        program.modules[0].structures[0].fields[0].mutable = true;
        program.modules[0].contract.public_items.clear();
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
        module
            .contract
            .public_items
            .push(PublicItem::Type(buffer.definition.clone()));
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
        let mut phantom = opaque(marker.clone());
        phantom.definition.kind = TypeDefKind::Struct;
        phantom.definition.generic_params.push(GenericParam {
            owner: marker.clone().into(),
            position: 0,
        });
        phantom
            .definition
            .fields
            .push(field("value", Ty::builtin(BuiltinType::U32)));
        module.contract.private_types.push(phantom);
        let choice = root.child(DefinitionKind::Enum, "Choice", 0).unwrap();
        let mut recursive = opaque(choice.clone());
        recursive.definition.kind = TypeDefKind::Enum;
        let parameter = GenericParam {
            owner: choice.clone().into(),
            position: 0,
        };
        let item = parameter.as_type();
        recursive.definition.generic_params.push(parameter);
        // The second payload rules out packing. Admission must still
        // check the stored parameter for Host values.
        recursive.definition.variants = vec![
            VariantDef {
                shape: Default::default(),
                name: "Next".into(),
                payload: vec![Ty::enumeration(nominal(&choice, vec![item.clone()]))],
            },
            VariantDef {
                shape: Default::default(),
                name: "Leaf".into(),
                payload: vec![item],
            },
        ];
        module.contract.private_types.push(recursive);
        let row = root.child(DefinitionKind::Struct, "Row", 0).unwrap();
        let mut wrapper = opaque(row.clone());
        wrapper.definition.kind = TypeDefKind::Struct;
        wrapper.definition.fields.push(field(
            "stored",
            Ty::enumeration(nominal(&choice, vec![Ty::tuple(vec![host.clone()])])),
        ));
        module.contract.private_types.push(wrapper);
        let unused = Ty::tuple(vec![host.clone(), application(&buffer, host.clone())]);
        let marker = Ty::structure(nominal(&marker, vec![unused]));
        let safe = Ty::enumeration(nominal(&choice, vec![marker]));
        module.native_imports.push(new_buffer(safe));
        let installed = Some(bindings.storage());
        link(&program, installed, &cancel).unwrap();
        for item in [
            host.clone(),
            Ty::tuple(vec![Ty::builtin(BuiltinType::I32), Ty::tuple(vec![host])]),
            Ty::structure(nominal(&row, vec![])),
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

        // No concrete enum layouts or constructors are present. After
        // replacing the recursive case by an empty one, the same generic
        // declaration has both managed and packed applications.
        #[cfg(target_pointer_width = "64")]
        {
            let module = &mut program.modules[0];
            let template = module
                .contract
                .private_types
                .iter_mut()
                .find(|ty| ty.declaration == choice)
                .unwrap();
            template.definition.variants[0].payload.clear();
            let [string, flag, rune] = [BuiltinType::String, BuiltinType::Bool, BuiltinType::Char]
                .map(|ty| Ty::enumeration(nominal(&choice, vec![Ty::builtin(ty)])));
            for item in [&string, &flag, &rune] {
                module.native_imports.push(new_buffer(item.clone()));
            }
            let storage = link(&program, installed, &cancel).unwrap();
            assert!(storage.buffer_enums[&string].is_none());
            assert_eq!(storage.buffer_enums[&flag].unwrap().kind().width(), 1);
            assert_eq!(storage.buffer_enums[&rune].unwrap().kind().width(), 4);
        }
    }
}
