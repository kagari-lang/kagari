use super::{
    async_cases::{await_fixture, install_futures},
    emit, fixture, with_origin,
};
use crate::{
    patch::{Function, Part, Patch},
    program::{
        CompactFunction, CompactModule,
        contract::{Key, Layout, ServiceRole, Shape, View, nominal},
        sections::Diagnostics,
    },
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::SlotType,
    ids::FunctionRef,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
};
use kagari_types::{
    scalar::BuiltinType::{I32, String, Unit},
    ty::{Ty, TyKind},
    variant::VariantShape,
    visibility::Visibility,
};
use std::{num::NonZeroUsize, sync::Arc};

// Node<T> -> Link<T> -> (Node<T>, T). In the mutable case the field
// holds [Link<T>]. The back edge precedes the possible Host exit.
fn chain(module: &mut CompactModule, payload: Ty, mutable: bool) -> (Ty, Ty) {
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let node = root.child(DefinitionKind::Struct, "Node", 0).unwrap();
    let link = root.child(DefinitionKind::Enum, "Link", 0).unwrap();
    let arguments = vec![payload.clone()];
    let node_ty = Ty::structure(nominal(&node, &arguments));
    let link_ty = Ty::enumeration(nominal(&link, &arguments));
    module.layouts.push(Layout {
        access: Visibility::Private,
        shape: Shape::Structure(StructLayout {
            fields: vec![StructFieldLayout {
                declaration: node.child(DefinitionKind::Field, "link", 0).unwrap(),
                name: "link".into(),
                visibility: Visibility::Private,
                ty: if mutable {
                    Ty::array(Box::new(link_ty.clone()))
                } else {
                    link_ty.clone()
                },
                mutable,
            }],
            declaration: node,
            arguments: arguments.clone(),
            is_value: false,
        }),
    });
    module.layouts.push(Layout {
        access: Visibility::Private,
        shape: Shape::Enumeration {
            layout: EnumLayout {
                variants: vec![
                    EnumVariantLayout {
                        declaration: link.child(DefinitionKind::Variant, "End", 0).unwrap(),
                        shape: VariantShape::Positional,
                        payload: vec![],
                    },
                    EnumVariantLayout {
                        declaration: link.child(DefinitionKind::Variant, "Next", 0).unwrap(),
                        shape: VariantShape::Positional,
                        payload: vec![Ty::tuple(vec![node_ty.clone(), payload])],
                    },
                ],
                declaration: link,
                arguments,
            },
            units: vec![true, false],
        },
    });
    (node_ty, link_ty)
}

fn suspend(body: &mut CompactFunction) {
    with_origin(
        body,
        Opcode::Await,
        Operands::Await {
            future: 1,
            result: ResultSlot::Unit,
        },
    );
}

#[test]
fn host_free_cycles_are_applied_and_shared_without_changing_gc_demand() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let module = &mut program.modules[0];
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let host = Ty::host(root.child(DefinitionKind::HostType, "Handle", 0).unwrap());
    let opaque = Ty::native_object(nominal(
        &root.child(DefinitionKind::NativeType, "Opaque", 0).unwrap(),
        &[],
    ));
    for (ty, role, symbol) in [
        (host.clone(), ServiceRole::Host, "Handle"),
        (opaque.clone(), ServiceRole::Traced, "Opaque"),
    ] {
        module.layouts.push(Layout {
            access: Visibility::Private,
            shape: Shape::Service {
                ty,
                role,
                binding: Key {
                    owner: module.identity.clone(),
                    symbol: symbol.into(),
                    arguments: vec![],
                },
            },
        });
    }
    let view = nominal(&root.child(DefinitionKind::Trait, "View", 0).unwrap(), &[]);
    module.interfaces.push(View {
        interface: view.clone(),
        access: Visibility::Private,
        methods: vec![],
        parents: vec![],
    });
    let text = Ty::builtin(String);
    let (pure, pure_link) = chain(module, text.clone(), false);
    let (dynamic, dynamic_link) = chain(module, host.clone(), false);
    let (mutable, mutable_link) = chain(module, Ty::builtin(Unit), true);
    let (escaping, escaping_link) =
        chain(module, Ty::tuple(vec![host.clone(), text.clone()]), true);
    let interface = Ty::interface(view);
    let function = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(text.clone()),
    });
    let array = |ty| SlotType::Value(Ty::array(Box::new(ty)));
    let body = &mut program.functions[0];
    body.refs.insert(0, SlotType::Value(pure.clone()));
    body.signature.result = pure.clone();
    body.refs.extend([
        SlotType::Value(pure_link),
        SlotType::Value(dynamic),
        SlotType::Value(dynamic_link),
        SlotType::Value(host.clone()),
        SlotType::Value(mutable.clone()),
        SlotType::Value(mutable_link),
        SlotType::Value(interface.clone()),
        SlotType::Value(opaque.clone()),
        array(text.clone()),
        SlotType::Value(function.clone()),
        array(Ty::builtin(I32)),
        array(pure),
        array(mutable),
        array(host),
        array(function),
        array(interface),
        array(opaque),
        SlotType::Value(escaping.clone()),
        SlotType::Value(escaping_link.clone()),
        array(escaping_link),
        array(escaping),
    ]);
    body.refs.resize(64, SlotType::Cell(text.clone()));
    body.refs.push(SlotType::Value(text));
    emit(body, Opcode::CaptureRef, Operands::A { a: 0 });
    suspend(body);
    suspend(body);
    with_origin(body, Opcode::ReturnRef, Operands::A { a: 0 });
    install_futures(&mut program);
    let verified = VerifiedCompactProgram::new(program, &CancellationToken::default()).unwrap();
    let id = FunctionRef::new(0);
    assert!(verified.closure_entry(id).unwrap().definitely_host_free());
    let parks = verified.park_liveness(id).unwrap();
    assert_eq!(parks.len(), 2);
    assert!(Arc::ptr_eq(
        parks[0].host_free.as_ref().unwrap(),
        parks[1].host_free.as_ref().unwrap()
    ));
    assert_eq!(parks[0].words(0), [3, 0]);
    assert_eq!(parks[1].words(0), [1, 0]);
    for park in parks {
        for local in (0..=65).chain([usize::MAX]) {
            assert_eq!(
                park.definitely_host_free(local),
                matches!(local, 0 | 2 | 6 | 7 | 10 | 12..=14 | 64),
                "r{local}"
            );
        }
    }
}

#[test]
fn host_free_rebuild_keeps_relocated_masks_and_rechecks_changed_banks() {
    let mut program = await_fixture(Ty::builtin(Unit));
    let body = &mut program.functions[0];
    body.refs.insert(0, SlotType::Value(Ty::builtin(String)));
    emit(body, Opcode::CaptureRef, Operands::A { a: 0 });
    suspend(body);
    with_origin(body, Opcode::ReturnUnit, Operands::None);
    let mut changed = body.clone();
    changed.refs[0] = SlotType::Cell(Ty::builtin(String));
    let mut ordinary = fixture(&[], &[], Unit).functions.remove(0);
    with_origin(&mut ordinary, Opcode::ReturnUnit, Operands::None);
    program.functions.push(ordinary.clone());
    program.source_manifest = Some(Diagnostics { documents: vec![] });
    install_futures(&mut program);
    let cancel = CancellationToken::default();
    let rebuild = |image: VerifiedCompactProgram, replacement: CompactFunction| {
        let patch = Patch {
            modules: vec![Part::new(replacement.identity.module().clone())],
            functions: vec![Function::Replace(replacement)],
            ..Patch::default()
        };
        image
            .rebuild(patch, &Default::default(), NonZeroUsize::MIN, &cancel)
            .unwrap()
    };
    let image = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let id = FunctionRef::new(0);
    let mask = image.park_liveness(id).unwrap()[0]
        .host_free
        .clone()
        .unwrap();
    let image = rebuild(image, ordinary);
    let park = &image.park_liveness(id).unwrap()[0];
    assert!(Arc::ptr_eq(&mask, park.host_free.as_ref().unwrap()));
    assert!(park.definitely_host_free(0));
    assert!(image.closure_entry(id).unwrap().definitely_host_free());
    let image = rebuild(image, changed);
    assert!(!image.park_liveness(id).unwrap()[0].definitely_host_free(0));
    assert!(!image.closure_entry(id).unwrap().definitely_host_free());
}
