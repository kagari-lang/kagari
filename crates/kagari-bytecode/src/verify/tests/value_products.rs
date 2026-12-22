//! Source-free Compact products. T1 counts type edges, L1 closes all
//! applications, and I6 consumes exact, accessible operands.

use super::{emit, fixture};
use crate::{
    edit::rewrite,
    program::{
        CompactProgram, ModuleRef,
        contract::{Layout, Shape, nominal},
        sections::Reload,
    },
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    wire,
    word::{AggregateMember, Opcode, Operands, decode_at},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
};
use kagari_types::{scalar::BuiltinType, ty::Ty, variant::VariantShape, visibility::Visibility};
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
    let mut program = fixture(&[BuiltinType::U64], &[], BuiltinType::Unit);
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
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 });
    emit(
        body,
        Opcode::MakeStruct,
        Operands::Construct {
            ref_base: 0,
            scalar_base: 1,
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
    emit(body, Opcode::ReturnUnit, Operands::None);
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
}
