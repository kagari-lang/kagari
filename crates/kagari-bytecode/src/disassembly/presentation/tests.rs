//! Contract tests for source-free presentation vocabulary and portable names.

use crate::disassembly::presentation::{DisplayContext, effects, physical, quoted};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{abi::representation::ValueType, effects::EffectSet};
use kagari_types::{
    language::Protocol,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};
use std::collections::BTreeMap;

fn module() -> ModuleIdentity {
    ModuleIdentity::new("game", ["model"]).unwrap()
}

fn child(owner: &DefinitionId, kind: DefinitionKind, name: &str) -> DefinitionId {
    owner.child(kind, name, 0).unwrap()
}

fn i32_ty() -> Ty {
    Ty::builtin(BuiltinType::I32)
}

#[test]
fn identity_and_associated_binding_order_are_independent_of_construction_order() {
    let render = |reverse: bool| {
        let root = DefinitionId::root(module()).unwrap();
        let owner = child(&root, DefinitionKind::Trait, "Convert");
        let names = if reverse { ["Z", "A"] } else { ["A", "Z"] };
        let mut bindings = BTreeMap::new();
        for name in names {
            let id = child(&owner, DefinitionKind::AssociatedType, name);
            bindings.insert(id, i32_ty());
        }
        let duplicate = root
            .child(DefinitionKind::Function, "generated", 2)
            .unwrap();

        let display = DisplayContext;
        (
            display.module(&module()),
            display.definition(&duplicate),
            display.ty(&Ty::interface(NominalTy {
                declaration: owner,
                arguments: vec![i32_ty()],
                associated_types: bindings,
            })),
        )
    };
    let expected = (
        "game::model".to_owned(),
        "game::model::generated#2".to_owned(),
        "trait game::model::Convert<i32, game::model::Convert::A = i32, game::model::Convert::Z = i32>"
            .to_owned(),
    );
    assert_eq!(render(false), expected);
    assert_eq!(render(true), expected);
}

#[test]
fn generic_projection_preserves_owner_receiver_interface_member_and_arguments() {
    let root = DefinitionId::root(module()).unwrap();
    let owner = child(&root, DefinitionKind::Function, "convert");
    let interface = child(&root, DefinitionKind::Trait, "Convert");
    let member = child(&interface, DefinitionKind::AssociatedType, "Output");

    let display = DisplayContext;
    let ty = Ty::new(TyKind::Projection {
        arguments: vec![Ty::self_type(interface.clone()), Ty::tuple(vec![i32_ty()])],
        receiver: Box::new(Ty::parameter(GenericParam {
            owner: owner.into(),
            position: 3,
        })),
        interface: Box::new(NominalTy {
            declaration: interface,
            arguments: vec![Ty::builtin(BuiltinType::String)],
            associated_types: BTreeMap::from([(member.clone(), i32_ty())]),
        }),
        member,
    });
    assert_eq!(
        display.ty(&ty),
        "<parameter<game::model::convert, 3> as game::model::Convert<String, game::model::Convert::Output = i32>>::game::model::Convert::Output<Self<game::model::Convert>, (i32,)>"
    );
}

#[test]
fn tuple_parameter_rendering_distinguishes_generated_binder_roles() {
    let member = Protocol::Hash
        .definition()
        .child(DefinitionKind::Method, "hash", 0)
        .unwrap();
    let display = DisplayContext;
    for (role, label) in [
        (TupleBinderRole::Helper, "helper"),
        (TupleBinderRole::Table, "table"),
        (
            TupleBinderRole::Wrapper(member),
            "wrapper<kagari-core::hash::Hash::hash>",
        ),
    ] {
        let owner = BinderOwner::Tuple(Box::new(TupleBinder {
            module: module(),
            protocol: TupleProtocol::Hash,
            arity: 2,
            role,
        }));
        assert_eq!(
            display.ty(&Ty::parameter(GenericParam { owner, position: 1 })),
            format!("parameter<tuple_binder<game::model, Hash, 2, {label}>, 1>")
        );
    }
}

#[test]
fn nominal_categories_and_host_identity_remain_explicit() {
    let root = DefinitionId::root(module()).unwrap();
    let nominal = |kind| NominalTy {
        declaration: child(&root, kind, "Item"),
        arguments: vec![],
        associated_types: BTreeMap::new(),
    };
    let cases = [
        (
            Ty::structure(nominal(DefinitionKind::Struct)),
            "struct game::model::Item",
        ),
        (
            Ty::native_object(nominal(DefinitionKind::NativeType)),
            "native_object game::model::Item",
        ),
        (
            Ty::enumeration(nominal(DefinitionKind::Enum)),
            "enum game::model::Item",
        ),
        (
            Ty::interface(nominal(DefinitionKind::Trait)),
            "trait game::model::Item",
        ),
        (
            Ty::host(child(&root, DefinitionKind::HostType, "Item")),
            "host game::model::Item",
        ),
    ];

    let display = DisplayContext;
    for (ty, expected) in cases {
        assert_eq!(display.ty(&ty), expected);
    }
}

#[test]
fn containers_functions_and_ranges_keep_all_type_facts() {
    let display = DisplayContext;
    let ty = Ty::new(TyKind::Function {
        params: vec![
            Ty::array(Box::new(i32_ty())),
            Ty::array(Box::new(Ty::tuple(vec![]))),
            Ty::tuple(vec![i32_ty(), Ty::builtin(BuiltinType::Bool)]),
        ],
        result: Box::new(Ty::builtin(BuiltinType::Never)),
    });
    assert_eq!(display.ty(&ty), "fn([i32], [()], (i32, bool)) -> !");
    for (kind, expected) in [
        (RangeKind::Exclusive, "Range<i32>"),
        (RangeKind::Inclusive, "RangeInclusive<i32>"),
        (RangeKind::From, "RangeFrom<i32>"),
        (RangeKind::To, "RangeTo<i32>"),
        (RangeKind::ToInclusive, "RangeToInclusive<i32>"),
        (RangeKind::Full, "RangeFull<i32>"),
    ] {
        assert_eq!(display.ty(&Ty::range(Box::new(i32_ty()), kind)), expected);
    }
}

#[test]
fn semantic_builtins_and_physical_representations_use_separate_vocabularies() {
    let display = DisplayContext;
    for (builtin, expected) in [
        (BuiltinType::Never, "!"),
        (BuiltinType::Unit, "()"),
        (BuiltinType::Bool, "bool"),
        (BuiltinType::I8, "i8"),
        (BuiltinType::I16, "i16"),
        (BuiltinType::I32, "i32"),
        (BuiltinType::I64, "i64"),
        (BuiltinType::U8, "u8"),
        (BuiltinType::U16, "u16"),
        (BuiltinType::U32, "u32"),
        (BuiltinType::U64, "u64"),
        (BuiltinType::F32, "f32"),
        (BuiltinType::F64, "f64"),
        (BuiltinType::String, "String"),
        (BuiltinType::Char, "char"),
    ] {
        assert_eq!(display.ty(&Ty::builtin(builtin)), expected);
    }
    for (ty, expected) in [
        (ValueType::Never, "never"),
        (ValueType::Unit, "unit"),
        (ValueType::Bool, "bool"),
        (ValueType::I32, "i32"),
        (ValueType::I64, "i64"),
        (ValueType::U64, "u64"),
        (ValueType::F32, "f32"),
        (ValueType::F64, "f64"),
        (ValueType::Str, "str"),
        (ValueType::HeapObject, "heap_object"),
        (ValueType::HostHandle, "host_handle"),
        (ValueType::Generic, "generic"),
        (ValueType::Char, "char"),
    ] {
        assert_eq!(physical(ty), expected);
    }
}

#[test]
fn recorded_effects_have_fixed_order_and_an_explicit_empty_set() {
    assert_eq!(effects(EffectSet::default()), "[]");
    assert_eq!(
        effects(EffectSet {
            reads_local: true,
            writes_local: true,
            reads_module: true,
            writes_module: true,
            reads_aggregate: true,
            writes_aggregate: true,
            reads_path: true,
            writes_path: true,
            allocates: true,
            calls: true,
            touches_runtime: true,
            may_trap: true,
            may_suspend: true,
        }),
        "[reads_local, writes_local, reads_module, writes_module, reads_aggregate, writes_aggregate, reads_path, writes_path, allocates, calls, touches_runtime, may_trap, may_suspend]"
    );
    assert_eq!(
        effects(EffectSet {
            writes_local: true,
            may_suspend: true,
            ..EffectSet::default()
        }),
        "[writes_local, may_suspend]"
    );
}

#[test]
fn quoted_text_preserves_unicode_but_cannot_inject_lines_or_terminal_controls() {
    assert_eq!(quoted("你好 café e\u{301} 🦀"), "\"你好 café e\u{301} 🦀\"");
    assert_eq!(
        quoted("\"\\\n\r\t\0\u{1b}[31m\u{85}"),
        "\"\\\"\\\\\\n\\r\\t\\0\\u{1b}[31m\\u{85}\""
    );
    for ch in [
        '\u{ad}',
        '\u{600}',
        '\u{61c}',
        '\u{6dd}',
        '\u{70f}',
        '\u{890}',
        '\u{8e2}',
        '\u{180e}',
        '\u{200b}',
        '\u{200e}',
        '\u{2028}',
        '\u{2029}',
        '\u{202e}',
        '\u{2060}',
        '\u{2066}',
        '\u{2069}',
        '\u{feff}',
        '\u{fff9}',
        '\u{110bd}',
        '\u{110cd}',
        '\u{13430}',
        '\u{1343f}',
        '\u{1bca0}',
        '\u{1d173}',
        '\u{e0001}',
        '\u{e0020}',
        '\u{e007f}',
    ] {
        assert_eq!(
            quoted(&ch.to_string()),
            format!("\"\\u{{{:x}}}\"", u32::from(ch))
        );
    }
}
