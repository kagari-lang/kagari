//! Source-free Compact products. T1 counts type edges, L1 closes all
//! applications, and I6 consumes exact, accessible operands.

mod windows;

use super::{emit, fixture};
use crate::{
    edit::rewrite,
    native::jit::project_image,
    program::{
        CompactProgram, ModuleRef,
        contract::{BodyRole, Key, Layout, Native, ServiceRole, Shape, nominal},
        sections::Reload,
    },
    verify::{Rule, VerifiedCompactProgram, VerifyError, groups::Action},
    wire,
    word::{AggregateMember, Opcode, Operands, ResultSlot, decode_at},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    exec_types::ConcreteFunctionIdentity,
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{JitInstruction, JitSlot, ScalarTerminator},
    layout::{
        EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout, transport::GroupLayout,
    },
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    variant::VariantShape,
    visibility::Visibility,
};
use std::assert_matches;

fn product(owner: &DefinitionId, name: &str, fields: &[(&str, Ty)]) -> StructLayout {
    let declaration = owner.child(DefinitionKind::Struct, name, 0).unwrap();
    let fields = fields
        .iter()
        .map(|(name, ty)| StructFieldLayout {
            declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
            name: (*name).into(),
            visibility: Visibility::Public,
            mutable: false,
            ty: ty.clone(),
        })
        .collect();
    StructLayout {
        declaration,
        is_value: true,
        arguments: vec![],
        fields,
    }
}

fn public(layout: StructLayout) -> Layout {
    Layout {
        access: Visibility::Public,
        shape: Shape::Structure(layout),
    }
}

fn load(program: &CompactProgram) -> Result<VerifiedCompactProgram, VerifyError> {
    let cancel = CancellationToken::default();
    let bytes = wire::encode(program, &cancel).unwrap();
    let program = wire::decode(&bytes, &cancel).unwrap();
    VerifiedCompactProgram::new(program, &cancel)
}

fn reject(program: &CompactProgram, expected: Rule, why: &str) {
    assert_matches!(load(program), Err(VerifyError::InvalidProduct { rule, reason, .. })
        if (rule, reason) == (expected, why));
}

#[test]
fn exact_product_access_survives_rewriting_and_checks_each_new_operation() {
    let mut program = fixture(
        &[BuiltinType::I32, BuiltinType::I32],
        &[BuiltinType::Bool],
        BuiltinType::I32,
    );
    let mut provider = program.modules[0].clone();
    provider.identity =
        ModuleIdentity::new(provider.identity.package().as_str(), ["provider"]).unwrap();
    let owner = DefinitionId::root(provider.identity.clone()).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(int.clone()));
    let point = product(&owner, "Point", &[("x", int.clone()), ("y", int)]);
    let view = product(&owner, "View", &[("data", array.clone())]);
    let point_ty = point.application();
    let view_ty = view.application();
    provider.layouts = vec![public(point), public(view)];
    program.modules[0].structures = vec![point_ty.clone(), view_ty.clone()];
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(provider);
    let body = &mut program.functions[0];
    body.signature.params.push(array.clone());
    body.refs = [array, point_ty, view_ty.clone(), view_ty]
        .map(SlotType::Value)
        .into();
    body.max_out_scalars = 2;
    body.max_out_refs = 1;
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 0 });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 4, b: 1 });
    emit(
        body,
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 0,
            scalar_base: 3,
            dst: 1,
            layout: 0,
            variant: None,
        },
    );
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 4, b: 0 });
    emit(
        body,
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 4,
            scalar_base: 0,
            dst: 2,
            layout: 1,
            variant: None,
        },
    );
    emit(body, Opcode::MoveRef, Operands::Ab { a: 3, b: 2 });
    emit(
        body,
        Opcode::GetStructFieldRef,
        Operands::AggregateRead {
            receiver: 3,
            dst: 0,
            layout: 1,
            member: AggregateMember::Field(0),
        },
    );
    emit(
        body,
        Opcode::GetStructFieldScalar,
        Operands::AggregateRead {
            receiver: 1,
            dst: 0,
            layout: 0,
            member: AggregateMember::Field(1),
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });

    let verified = load(&program).unwrap();
    let raw = verified.program();
    let root = raw.root;
    assert_eq!(
        raw.modules[root.index()].structures,
        program.modules[0].structures
    );
    let plans = &verified.layout(root).structures;
    assert_eq!(plans[0].field(1), Some((SlotBank::Scalar, 1)));
    assert_eq!(plans[1].field(0), Some((SlotBank::Ref, 0)));

    let insert = |opcode, operands| {
        let mut draft = raw.clone();
        rewrite(
            &mut draft.functions[0],
            &CancellationToken::default(),
            |op| {
                let item = (op.opcode, op.operands);
                if op.opcode == Opcode::ReturnScalar {
                    vec![(opcode, operands), item]
                } else {
                    vec![item]
                }
            },
        )
        .unwrap();
        draft
    };
    let read = |receiver| Operands::AggregateRead {
        receiver,
        dst: 0,
        layout: 0,
        member: AggregateMember::Field(0),
    };
    let edited = load(&insert(Opcode::GetStructFieldScalar, read(1))).unwrap();
    let before_return = raw.functions[0].words.len() - 1;
    let inserted = decode_at(&edited.program().functions[0].words, before_return).unwrap();
    assert_eq!(
        (inserted.opcode, inserted.operands),
        (Opcode::GetStructFieldScalar, read(1))
    );
    reject(
        &insert(Opcode::GetStructFieldScalar, read(3)),
        Rule::Word,
        "local operand exact type",
    );
    for (op, receiver, layout) in [
        (Opcode::SetStructFieldScalar, 1, 0),
        (Opcode::SetStructFieldRef, 3, 1),
    ] {
        reject(
            &insert(
                op,
                Operands::StructFieldWrite {
                    receiver,
                    src: 0,
                    layout,
                    field: 0,
                },
            ),
            Rule::Link,
            "write to immutable struct field",
        );
    }
    let mut identity = insert(Opcode::IdentityEq, Operands::Abc { a: 2, b: 1, c: 1 });
    reject(
        &identity,
        Rule::Word,
        "identity comparison requires object references",
    );
    let caller = root.index();
    let supplier = identity.modules[caller].dependencies[0].index();
    let Shape::Structure(point) = &mut identity.modules[supplier].layouts[0].shape else {
        unreachable!()
    };
    point.is_value = false;
    let object = point.application();
    identity.modules[caller].structures[0] = object.clone();
    identity.functions[0].refs[1] = SlotType::Value(object);
    load(&identity).unwrap();

    let Shape::Structure(view) = &mut program.modules[1].layouts[1].shape else {
        unreachable!()
    };
    view.fields[0].visibility = Visibility::Private;
    reject(&program, Rule::Link, "struct field construction access");
}

#[test]
fn closure_product_destination_does_not_select_the_supplier_abi() {
    let cancel = CancellationToken::default();
    let mut program = fixture(&[], &[BuiltinType::I32], BuiltinType::I32);
    let owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let pair = product(&owner, "Pair", &[("x", int.clone()), ("y", int.clone())]);
    let item = pair.application();
    program.modules[0].structures.push(item.clone());
    program.modules[0].layouts.push(public(pair));
    let callable = Ty::new(TyKind::Function {
        params: vec![item.clone()],
        result: Box::new(item.clone()),
    });
    let caller = &mut program.functions[0];
    let mut supplier = caller.clone();
    caller.signature.params = vec![callable.clone(), item.clone()];
    caller.refs = [callable.clone(), item.clone(), callable, item.clone()]
        .map(SlotType::Value)
        .into();
    caller.max_out_refs = 1;
    for target in [1, 2] {
        emit(
            caller,
            Opcode::MakeClosure,
            Operands::MakeClosure {
                ref_base: 0,
                scalar_base: 0,
                dst: 2,
                target,
            },
        );
    }
    // Call the incoming function, not either constructor above.
    emit(caller, Opcode::MoveToOutRef, Operands::Ab { a: 4, b: 1 });
    emit(
        caller,
        Opcode::CallClosure,
        Operands::CallClosure {
            receiver: 0,
            ref_base: 4,
            scalar_base: 0,
            result: ResultSlot::Ref(3),
        },
    );
    emit(
        caller,
        Opcode::GetStructFieldScalar,
        Operands::AggregateRead {
            receiver: 3,
            dst: 0,
            layout: 0,
            member: AggregateMember::Field(1),
        },
    );
    emit(caller, Opcode::ReturnScalar, Operands::A { a: 0 });

    supplier.signature.params = vec![item.clone()];
    supplier.signature.result = item.clone();
    supplier.refs = vec![SlotType::Value(item); 2];
    supplier.max_out_scalars = 2;
    for (name, role) in [
        ("generated", BodyRole::Captured),
        ("named", BodyRole::Ordinary),
        ("capturing", BodyRole::Captured),
        ("delayed", BodyRole::Captured),
    ] {
        let mut body = supplier.clone();
        body.identity.declaration = owner.child(DefinitionKind::Function, name, 0).unwrap();
        body.role = role;
        if name == "capturing" {
            emit(&mut body, Opcode::CaptureScalar, Operands::A { a: 0 });
        } else {
            emit(
                &mut body,
                Opcode::LoadImmI,
                Operands::Imm { dst: 0, imm: 7 },
            );
        }
        for a in [1, 2] {
            emit(&mut body, Opcode::MoveToOutScalar, Operands::Ab { a, b: 0 });
        }
        emit(
            &mut body,
            Opcode::MakeStruct,
            Operands::Construct {
                ref_base: 0,
                scalar_base: 1,
                dst: 1,
                layout: 0,
                variant: None,
            },
        );
        if name == "delayed" {
            emit(
                &mut body,
                Opcode::AddI32,
                Operands::Abc { a: 0, b: 0, c: 0 },
            );
        }
        emit(&mut body, Opcode::ReturnRef, Operands::A { a: 1 });
        program.functions.push(body);
    }
    let (parts, image) = load(&program)
        .unwrap()
        .prepare_for_link(false, true, &Default::default(), &cancel, |verified| {
            project_image(verified, &cancel)
        })
        .unwrap();
    let body = |i: usize| image[i].as_ref().unwrap();
    let Some(Action::Call {
        base: None,
        result: Some(home),
    }) = parts.groups[&FunctionRef::new(0)].action(3)
    else {
        panic!("missing closure destination");
    };
    assert_eq!(home.logical, 3);
    assert_eq!(
        parts.groups[&FunctionRef::new(1)].result(),
        Some(home.layout)
    );
    assert_eq!((body(1).ref_count, body(1).param_count), (1, 0));
    assert_matches!(
        body(1).blocks[0].terminator,
        ScalarTerminator::Return { value: JitSlot::Group(words, None), .. } if words.width() == 2
    );
    for index in [2, 3, 4] {
        assert!(body(index).group_result.is_none());
        assert_matches!(
            body(index).blocks[0].terminator,
            ScalarTerminator::Return {
                value: JitSlot::Root(_),
                ..
            }
        );
    }
    let dispatch = body(0).blocks[0]
        .instructions
        .iter()
        .find_map(|op| match op {
            JitInstruction::Dispatch(dispatch) => Some(dispatch),
            _ => None,
        })
        .expect("guarded dynamic call");
    assert_eq!(dispatch.signature, None);
    assert_eq!(dispatch.arms.len(), 1);
    assert_eq!(dispatch.arms[0].target, 1);
    assert_eq!(dispatch.arms[0].result, dispatch.call.result);
    assert_matches!(dispatch.call.result, JitSlot::Group(words, None) if words.width() == 2);
}

#[test]
fn phantom_arguments_require_exact_definitions_even_without_instructions() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    emit(
        &mut program.functions[0],
        Opcode::ReturnUnit,
        Operands::None,
    );
    let owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let mut view = product(
        &owner,
        "View",
        &[("data", Ty::array(Box::new(Ty::builtin(BuiltinType::I32))))],
    );
    let mut phantom = product(&owner, "Phantom", &[]);
    phantom.arguments.push(view.application());
    program.modules[0].structures.push(phantom.application());
    program.modules[0].layouts = vec![public(phantom.clone()), public(view.clone())];
    load(&program).unwrap();
    program.modules[0].layouts.pop();
    reject(&program, Rule::Type, "missing closed layout");
    view.fields[0].mutable = true;
    program.modules[0].layouts.push(public(view.clone()));
    reject(&program, Rule::Type, "writable value struct field");
    view.fields[0].mutable = false;
    program.modules[0].layouts[1] = public(view.clone());
    phantom.is_value = false;
    phantom.arguments = vec![Ty::builtin(BuiltinType::Bool)];
    program.modules[0].layouts.push(public(phantom));
    reject(&program, Rule::Type, "inconsistent struct category");

    // An optional-only use must resolve the exact category independently.
    program.modules[0].layouts.pop();
    program.reload = Some(Reload {
        recipes: vec![],
        extra_layouts: vec![Ty::array(Box::new(view.application()))],
    });
    assert_eq!(load(&program).unwrap().program().reload, program.reload);
    let object = Ty::structure(nominal(&view.declaration, &[]));
    program.reload.as_mut().unwrap().extra_layouts[0] = Ty::array(Box::new(object));
    assert!(load(&program).unwrap().program().reload.is_none());
}

#[test]
fn buffer_imports_require_closed_element_applications() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    program.functions.clear();
    let module = &mut program.modules[0];
    module.identity = ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap();
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    let buffer = root.child(DefinitionKind::NativeType, "Buffer", 0).unwrap();
    let new = root
        .child(DefinitionKind::Impl, "", 0)
        .unwrap()
        .child(DefinitionKind::Method, "new", 0)
        .unwrap();
    let mut row = product(&root, "Row", &[]);
    row.is_value = false;
    let service = |arguments: Vec<Ty>| Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: Ty::native_object(nominal(&buffer, &arguments)),
            role: ServiceRole::Storage,
            binding: Key {
                owner: buffer.module().clone(),
                symbol: "Buffer".into(),
                arguments,
            },
        },
    };
    let import = |item: Ty| Native {
        receiver_access: None,
        result_adapter: None,
        instance: ConcreteFunctionIdentity {
            declaration: new.clone(),
            arguments: vec![item.clone()],
            generated: None,
        },
        access: Visibility::Public,
        signature: Signature {
            params: vec![Ty::builtin(BuiltinType::U64)],
            result: service(vec![item]).ty(),
        },
        callbacks: vec![],
    };
    module.layouts = vec![public(row.clone()), service(vec![row.application()])];
    module.native_imports.push(import(row.application()));
    load(&program).unwrap();

    // L1: the outer service is present; Row<> cannot stand in for Row<bool>.
    let missing = Ty::structure(nominal(&row.declaration, &[Ty::builtin(BuiltinType::Bool)]));
    let bare = service(vec![]);
    for item in [missing, bare.ty()] {
        program.modules[0].layouts[1] = service(vec![item.clone()]);
        program.modules[0].native_imports[0] = import(item);
        reject(&program, Rule::Type, "missing closed layout");
    }
    // Supplying a nominal layout cannot turn a zero-argument Buffer into storage.
    program.modules[0].layouts.push(bare);
    reject(&program, Rule::Link, "service binding or role");
}

#[test]
fn recursive_layout_edge_is_valid_in_an_empty_array() {
    let mut program = fixture(&[], &[], BuiltinType::Unit);
    let owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let mut node = product(&owner, "Node", &[("next", Ty::builtin(BuiltinType::Unit))]);
    let ty = node.application();
    node.fields[0].ty = ty.clone();
    program.modules[0].layouts.push(public(node));
    let body = &mut program.functions[0];
    body.refs.push(SlotType::Value(Ty::array(Box::new(ty))));
    emit(
        body,
        Opcode::MakeArrayRef,
        Operands::MakeArray {
            dst: 0,
            base: 0,
            count: 0,
        },
    );
    emit(body, Opcode::ReturnUnit, Operands::None);
    let verified = load(&program).unwrap();
    assert_eq!(
        verified.program().modules[0].layouts,
        program.modules[0].layouts
    );
}

#[test]
fn value_payload_does_not_supply_a_non_null_niche() {
    let mut program = fixture(&[BuiltinType::U64], &[BuiltinType::U32], BuiltinType::U32);
    let owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let player = product(
        &owner,
        "PlayerId",
        &[("value", Ty::builtin(BuiltinType::U64))],
    );
    let declaration = owner.child(DefinitionKind::Enum, "MaybeId", 0).unwrap();
    let variant = |name, payload| EnumVariantLayout {
        shape: VariantShape::Positional,
        declaration: declaration.child(DefinitionKind::Variant, name, 0).unwrap(),
        payload,
    };
    let layout = EnumLayout {
        variants: vec![
            variant("None", vec![]),
            variant("Some", vec![player.application()]),
        ],
        declaration,
        arguments: vec![],
    };
    let body = &mut program.functions[0];
    body.refs = vec![
        SlotType::Value(player.application()),
        SlotType::Value(layout.application()),
    ];
    body.max_out_refs = 1;
    body.max_out_scalars = 1;
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(
        body,
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 0,
            scalar_base: 2,
            dst: 0,
            layout: 0,
            variant: None,
        },
    );
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
    emit(
        body,
        Opcode::MakeEnum,
        Operands::Construct {
            ref_base: 2,
            scalar_base: 0,
            dst: 1,
            layout: 0,
            variant: Some(1),
        },
    );
    // The projected ID immediately precedes its still-live parent. A pair
    // copy would both return the ordinal and overwrite the next tag.
    emit(
        body,
        Opcode::GetEnumPayloadRef,
        Operands::AggregateRead {
            receiver: 1,
            layout: 0,
            member: AggregateMember::Payload {
                variant: 1,
                field: 0,
            },
            dst: 0,
        },
    );
    emit(
        body,
        Opcode::EnumTag,
        Operands::AggregateRead {
            receiver: 1,
            layout: 0,
            member: AggregateMember::Tag,
            dst: 1,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    let module = &mut program.modules[0];
    module.structures.push(player.application());
    module.enumerations.push(layout.application());
    module.layouts.push(public(player));
    module.layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Enumeration {
            layout,
            units: vec![true, false],
        },
    });
    let verified = load(&program).unwrap();
    assert_eq!(
        verified.layout(verified.program().root).enums[0]
            .storage
            .direct_tag(),
        None
    );
    let ty = &program.modules[0].enumerations[0];
    assert_eq!(
        verified.storage_layouts().array(ty).physical(),
        ArrayKind::Ref
    );
    assert_eq!(
        verified.applications.transport(ty, true, 2),
        Ok(GroupLayout::ProductEnum {
            product_tag: 1,
            scalar: BuiltinType::U64
        })
    );
    let (parts, ()) = verified
        .prepare_for_link(
            false,
            true,
            &Default::default(),
            &CancellationToken::default(),
            |_| Ok::<_, Cancelled>(()),
        )
        .unwrap();
    let groups = &parts.groups[&FunctionRef::new(0)];
    assert_matches!(
        groups.action(3),
        Some(Action::Make {
            tag: 1,
            payload: 1,
            width: 2,
            ..
        })
    );
    assert_matches!(
        groups.action(4),
        Some(Action::Payload { tag: 1, offset: 1, width: 1, src, dst }) if dst + 1 == src
    );
}
