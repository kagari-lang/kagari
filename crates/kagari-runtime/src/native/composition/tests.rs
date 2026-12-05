//! Source-free nominal checks and optional origin forwarding at the policy boundary.
use super::*;
#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::test_support::native::program::ProgramFixture;
use crate::{
    error::RuntimeErrorKind,
    error_trace::ErrorTrace,
    module::ExecutableModule,
    native::types::VariantRef,
    value::{
        aggregates::enumerations::EnumObject,
        carriers::{RootedValue, ScopedValue},
    },
};
use kagari_abi::representation::ValueType;
use kagari_bytecode::{module::BytecodeModule, program::ModuleRef};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_contract::declarations::{TypeDeclaration, TypeDef, TypeDefKind};
use kagari_contract::{
    layout::{EnumLayout, EnumVariantLayout},
    types::PublicItem,
};
use kagari_types::{
    declaration::VariantDef,
    language::binding,
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy},
};

#[derive(Debug)]
struct Unused;

impl PairPolicy for Unused {
    fn validate(&self, _: &PairContext<'_>) -> NativeResult<()> {
        unreachable!()
    }

    fn on_output(&self, _: &mut PairContext<'_>, _: usize) -> NativeResult<PairDecision> {
        unreachable!()
    }
}

fn fixture(runtime: &mut Runtime) -> (ExecutableModule, Vec<TypeArgument>, VariantRef, VariantRef) {
    let name = binding::result_declaration();
    let declared = name.clone();
    let identity = name.module().clone();
    let root = DefinitionId::root(identity.clone()).unwrap();
    let ok = declared.child(DefinitionKind::Variant, "Ok", 0).unwrap();
    let foreign = root.child(DefinitionKind::Enum, "Other", 0).unwrap();
    let error = declared.child(DefinitionKind::Variant, "Err", 0).unwrap();
    let other = foreign.child(DefinitionKind::Variant, "Err", 0).unwrap();
    let scalar = Ty::Builtin(BuiltinType::I32);
    let boolean = Ty::Builtin(BuiltinType::Bool);
    let pair = Ty::Tuple(vec![scalar.clone(), scalar.clone()]);
    let types = [
        (declared.clone(), scalar.clone(), scalar.clone()),
        (declared.clone(), pair.clone(), scalar.clone()),
        (declared.clone(), pair, boolean.clone()),
        (foreign.clone(), scalar.clone(), scalar),
    ];
    let layouts = types
        .iter()
        .map(|(declaration, success, payload)| EnumLayout {
            declaration: declaration.clone(),
            arguments: vec![success.clone(), payload.clone()],
            variants: if *declaration == declared {
                vec![
                    EnumVariantLayout {
                        declaration: ok.clone(),
                        payload: vec![success.clone()],
                        reports_failure: false,
                        shape: Default::default(),
                    },
                    EnumVariantLayout {
                        declaration: error.clone(),
                        payload: vec![payload.clone()],
                        reports_failure: true,
                        shape: Default::default(),
                    },
                ]
            } else {
                vec![EnumVariantLayout {
                    declaration: other.clone(),
                    payload: vec![payload.clone()],
                    reports_failure: false,
                    shape: Default::default(),
                }]
            },
        })
        .collect();
    let params = [0, 1].map(|position| GenericParam {
        owner: (&declared).into(),
        position,
    });
    let result = TypeDef {
        name: "Result".into(),
        kind: TypeDefKind::Enum,
        generic_params: params.to_vec(),
        bounds: vec![],
        fields: vec![],
        variants: vec![
            VariantDef {
                name: "Ok".into(),
                reports_failure: false,
                shape: Default::default(),
                payload: vec![params[0].as_type()],
            },
            VariantDef {
                name: "Err".into(),
                reports_failure: true,
                shape: Default::default(),
                payload: vec![params[1].as_type()],
            },
        ],
    };
    let owner_program = load_bytecode(
        runtime,
        "pair-origin",
        ProgramFixture {
            root: ModuleRef::new(0),
            exports: Default::default(),
            modules: vec![BytecodeModule {
                identity,
                enumerations: layouts,
                public_items: vec![PublicItem::Type(result)],
                private_types: vec![TypeDeclaration {
                    declaration: foreign.clone(),
                    definition: TypeDef {
                        name: "Other".into(),
                        kind: TypeDefKind::Enum,
                        generic_params: [0, 1]
                            .into_iter()
                            .map(|position| GenericParam {
                                owner: (&foreign).into(),
                                position,
                            })
                            .collect(),
                        bounds: vec![],
                        fields: vec![],
                        variants: vec![VariantDef {
                            name: "Err".into(),
                            payload: vec![
                                GenericParam {
                                    owner: foreign.into(),
                                    position: 1,
                                }
                                .as_type(),
                            ],
                            reports_failure: false,
                            shape: Default::default(),
                        }],
                    },
                }],
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap();
    let owner = runtime.select_program(&owner_program).unwrap();
    let types = types
        .into_iter()
        .map(|(declaration, success, payload)| {
            Ty::Enum(NominalTy {
                declaration,
                arguments: vec![success, payload],
                associated_types: Default::default(),
            })
        })
        .collect::<Vec<_>>();

    let types = runtime.resolve_type_arguments(&owner, &types).unwrap();
    (
        owner,
        types,
        VariantRef { id: error },
        VariantRef { id: other },
    )
}

#[test]
fn composition_preserves_original_optional_origin_and_checks_payload_identity() {
    let mut runtime = Runtime::default();
    let (owner, types, error, foreign) = fixture(&mut runtime);
    let contract = ColdComposition {
        owner: owner.clone(),
        inputs: [types[0].clone(), types[0].clone()],
        output: types[1].clone(),
        policy: Arc::new(Unused),
    };
    let baseline = runtime.collected_gc_stats().root_registrations;
    for origin in [None, Some(ErrorTrace::capture(runtime.resources()))] {
        let layout = runtime
            .checked_enum_variant(&owner, &types[0], &error)
            .unwrap();
        let root = runtime
            .memory
            .scope(&runtime.resources, |cx, _| {
                let object =
                    EnumObject::alloc(cx, layout, &[ScopedValue::from(7_i32)], origin.clone())?;
                ScopedValue::managed(object).retain(cx)
            })
            .unwrap();
        let outputs = [Some(root), None];
        let forwarded = {
            let mut cx = PairContext {
                runtime: &mut runtime,
                contract: &contract,
                outputs: &outputs,
            };
            let same_output = cx.output(0).unwrap().unwrap();
            assert_eq!(
                cx.runtime.collected_gc_stats().root_registrations,
                baseline + 1
            );
            drop(same_output);
            let forwarded = cx.forward_variant(0, &types[1], &error).unwrap();
            for (target, variant, reason) in [
                (&types[2], &error, "different error payload type"),
                (&types[3], &error, "different nominal carrier"),
                (&types[1], &foreign, "foreign same-spelled variant"),
            ] {
                assert_eq!(
                    cx.forward_variant(0, target, variant).unwrap_err().kind(),
                    RuntimeErrorKind::ModuleValidation,
                    "{reason}"
                );
            }
            assert_eq!(
                cx.allocate_enum(&types[1], &error, vec![RootedValue::from(true)])
                    .unwrap_err()
                    .kind(),
                RuntimeErrorKind::ScriptTrap,
                "malformed target payload must reach semantic payload admission"
            );
            forwarded
        };
        runtime.collect_garbage().unwrap();
        runtime
            .memory
            .scope(&runtime.resources, |cx, _| {
                let value = forwarded.get(cx)?;
                let object = cx.downcast::<EnumObject>(value.object().unwrap())?;
                let after = cx.read(object, |object| object.origin().cloned());
                match (&origin, after) {
                    (None, None) => {}
                    (Some(before), Some(after)) => assert!(Arc::ptr_eq(before, &after)),
                    other => panic!("origin changed: {other:?}"),
                }
                assert_eq!(cx.read(object, EnumObject::len), 1);
                assert_eq!(
                    EnumObject::get(cx, object, 0)?.scalar_payload(),
                    Some((ValueType::I32, 7))
                );
                Ok(())
            })
            .unwrap();
        drop(outputs);
        drop(forwarded);
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.collected_gc_stats().root_registrations, baseline);
    }
}
