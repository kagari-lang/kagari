use super::{DefaultTemplateSpec, LoweredDefault, lower_default, trait_default_assumptions};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FnDecl, TraitDef,
    callable::{CallableImplementation, MethodPolicy},
    script::ScriptExpr,
};
use kagari_types::{
    declaration::{AssociatedTypeDef, FnSignatureCore, Param},
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES},
    },
};
use std::{collections::BTreeMap, slice};

struct Fixture {
    iterable: DefinitionId,
    iterator: DefinitionId,
    item: DefinitionId,
    iter: DefinitionId,
    iterator_item: DefinitionId,
}

impl Fixture {
    fn new() -> Self {
        let iterable = identity(DefinitionKind::Trait, "Iterable");
        let iterator = identity(DefinitionKind::Trait, "Iterator");
        let item = child(iterable.clone(), DefinitionKind::AssociatedType, "Item");
        let iter = child(iterable.clone(), DefinitionKind::AssociatedType, "Iter");
        let iterator_item = child(iterator.clone(), DefinitionKind::AssociatedType, "Item");
        Self {
            iterable,
            iterator,
            item,
            iter,
            iterator_item,
        }
    }

    fn projection(&self, receiver: &Ty, member: DefinitionId) -> Ty {
        projection(
            receiver.clone(),
            nominal(self.iterable.clone(), vec![]),
            member,
            vec![],
        )
    }

    fn iterable(&self, item: Ty, cursor: Option<Ty>) -> NominalTy {
        let mut interface = nominal(self.iterable.clone(), vec![]);
        interface.associated_types.insert(self.item.clone(), item);
        if let Some(cursor) = cursor {
            interface.associated_types.insert(self.iter.clone(), cursor);
        }
        interface
    }

    fn source(
        &self,
        receiver: Ty,
        item: Ty,
        cursor: Ty,
    ) -> (Vec<GenericBound>, Vec<NativeCallableRequirement>) {
        let iterable = self.iterable(item.clone(), Some(cursor.clone()));
        let mut iterator = nominal(self.iterator.clone(), vec![]);
        iterator
            .associated_types
            .insert(self.iterator_item.clone(), item);
        (
            vec![
                bound(receiver.clone(), iterable.clone()),
                bound(cursor.clone(), iterator.clone()),
            ],
            vec![
                self.call(receiver, iterable, "iter", vec![]),
                self.call(cursor, iterator, "next", vec![]),
            ],
        )
    }

    fn call(
        &self,
        receiver: Ty,
        interface: NominalTy,
        name: &str,
        arguments: Vec<Ty>,
    ) -> NativeCallableRequirement {
        NativeCallableRequirement {
            receiver,
            member: child(interface.declaration.clone(), DefinitionKind::Method, name),
            interface,
            arguments,
        }
    }

    fn lower(&self, spec: DefaultTemplateSpec<'_>) -> LoweredDefault {
        lower_default(spec, &CancellationToken::default()).unwrap()
    }
}

fn identity(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(
        ModuleIdentity::new("example", ["defaults"])
            .unwrap()
            .clone(),
    )
    .unwrap();
    child(root, kind, name)
}

fn child(owner: DefinitionId, kind: DefinitionKind, name: &str) -> DefinitionId {
    owner.child(kind, name, 0).unwrap()
}

fn nominal(declaration: DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration,
        arguments,
        associated_types: BTreeMap::new(),
    }
}

fn parameter(owner: DefinitionId, position: usize) -> Ty {
    GenericParam {
        owner: owner.into(),
        position,
    }
    .as_type()
}

fn projection(receiver: Ty, interface: NominalTy, member: DefinitionId, arguments: Vec<Ty>) -> Ty {
    Ty::new(TyKind::Projection {
        receiver: Box::new(receiver),
        interface: Box::new(interface),
        member,
        arguments,
    })
}

fn bound(ty: Ty, interface: NominalTy) -> GenericBound {
    GenericBound {
        ty,
        constraints: vec![interface],
    }
}

fn method(name: &str, receiver: Ty, result: Ty) -> FnDecl {
    FnDecl {
        host_policy: None,
        method_policy: MethodPolicy::default(),
        implementation: CallableImplementation::Required,
        signature: FnSignatureCore {
            name: name.into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "self".into(),
                ty: receiver,
                mutable: false,
            }],
            return_type: result,
        },
    }
}

fn assert_bounds(_fixture: &Fixture, actual: &[GenericBound], expected: Vec<GenericBound>) {
    assert_eq!(
        actual,
        GenericBound::normalize(expected, &Default::default()).unwrap()
    );
}

#[test]
fn list_hidden_cursor_preserves_requirements_and_concrete_result() {
    let fixture = Fixture::new();
    let list = identity(DefinitionKind::Trait, "List");
    let ord = identity(DefinitionKind::Trait, "Ord");
    let vec = identity(DefinitionKind::NativeType, "Vec");
    let method_id = child(list.clone(), DefinitionKind::Method, "sorted_by_key");
    let template = identity(DefinitionKind::Function, "list_sorted_by_key");
    let receiver = Ty::self_type(list.clone());
    let item = parameter(list.clone(), 0);
    let key = parameter(method_id.clone(), 0);
    let cursor = projection(
        receiver.clone(),
        fixture.iterable(item.clone(), None),
        fixture.iter.clone(),
        vec![],
    );
    let arguments = vec![receiver.clone(), item.clone(), key.clone(), cursor.clone()];
    let mut method = method(
        "sorted_by_key",
        receiver.clone(),
        Ty::interface(nominal(list.clone(), vec![item.clone()])),
    );
    method.signature.generic_params.push(GenericParam {
        owner: method_id.into(),
        position: 0,
    });
    method
        .signature
        .bounds
        .push(bound(key.clone(), nominal(ord.clone(), vec![])));
    method.signature.params.push(Param {
        name: "key".into(),
        mutable: false,
        ty: Ty::new(TyKind::Function {
            params: vec![item.clone()],
            result: Box::new(key.clone()),
        }),
    });
    let (mut assumptions, source_calls) = fixture.source(receiver.clone(), item.clone(), cursor);
    assumptions.push(bound(receiver, nominal(list.clone(), vec![item.clone()])));
    let mut requirements = vec![fixture.call(key, nominal(ord.clone(), vec![]), "cmp", vec![])];
    requirements.extend(source_calls);
    let concrete_result = Ty::native_object(nominal(vec.clone(), vec![item]));
    let original = method.clone();
    let lowered = fixture.lower(DefaultTemplateSpec {
        method: &method,
        template: template.clone(),
        arguments: &arguments,
        assumptions: &assumptions,
        requirements: &requirements,
        concrete_result: Some(&concrete_result),
    });
    let p = |index| parameter(template.clone(), index);
    assert_eq!(method, original);
    let ScriptExpr::Call {
        callee,
        type_arguments,
        arguments: values,
    } = &lowered.body
    else {
        panic!("ordinary call body")
    };
    assert_eq!(type_arguments, &arguments);
    assert_eq!(
        values,
        &method
            .signature
            .params
            .iter()
            .map(|parameter| ScriptExpr::Name(parameter.name.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(**callee, ScriptExpr::Definition(template.clone()));
    assert_eq!(lowered.template.signature.name, "list_sorted_by_key");
    assert_eq!(
        lowered.template.implementation,
        CallableImplementation::Native(template.clone())
    );
    assert_eq!(
        lowered
            .template
            .signature
            .generic_params
            .iter()
            .map(GenericParam::as_type)
            .collect::<Vec<_>>(),
        (0..4).map(p).collect::<Vec<_>>()
    );
    assert_eq!(lowered.template.signature.params[0].name, "__receiver");
    assert_eq!(lowered.template.signature.params[0].ty, p(0));
    assert_eq!(
        lowered.template.signature.params[1].ty,
        Ty::new(TyKind::Function {
            params: vec![p(1)],
            result: Box::new(p(2))
        })
    );
    assert_eq!(
        lowered.template.signature.return_type,
        Ty::interface(nominal(list.clone(), vec![p(1)]))
    );
    assert_eq!(
        lowered.concrete_result,
        Some(Ty::native_object(nominal(vec, vec![p(1)])))
    );
    assert_eq!(
        lowered.binding_signature().params,
        lowered
            .template
            .signature
            .params
            .iter()
            .map(|param| param.ty.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        lowered.binding_signature().result,
        lowered.concrete_result.clone().unwrap()
    );
    let (mut expected_bounds, expected_calls) = fixture.source(p(0), p(1), p(3));
    expected_bounds.extend([
        bound(p(0), nominal(list, vec![p(1)])),
        bound(p(2), nominal(ord.clone(), vec![])),
    ]);
    assert_bounds(
        &fixture,
        &lowered.template.signature.bounds,
        expected_bounds,
    );
    let mut expected = vec![fixture.call(p(2), nominal(ord, vec![]), "cmp", vec![])];
    expected.extend(expected_calls);
    assert_eq!(lowered.requirements, expected);
}

#[test]
fn paired_iterables_keep_distinct_receivers_items_and_cursors() {
    for paired in ["zip", "chain"] {
        let fixture = Fixture::new();
        let template = identity(DefinitionKind::Function, paired);
        let method_id = child(fixture.iterable.clone(), DefinitionKind::Method, paired);
        let adapter = identity(DefinitionKind::NativeType, "Adapter");
        let left = Ty::self_type(fixture.iterable.clone());
        let item = fixture.projection(&left, fixture.item.clone());
        let right = parameter(method_id.clone(), 0);
        let right_item = if paired == "zip" {
            fixture.projection(&right, fixture.item.clone())
        } else {
            item.clone()
        };
        let left_cursor = fixture.projection(&left, fixture.iter.clone());
        let right_cursor = if paired == "chain" {
            projection(
                right.clone(),
                fixture.iterable(item.clone(), None),
                fixture.iter.clone(),
                vec![],
            )
        } else {
            fixture.projection(&right, fixture.iter.clone())
        };
        let mut arguments = vec![left.clone(), item.clone(), right.clone()];
        if paired == "zip" {
            arguments.push(right_item.clone());
        }
        arguments.extend([left_cursor.clone(), right_cursor.clone()]);
        let mut method = method(
            paired,
            left.clone(),
            Ty::native_object(nominal(
                adapter.clone(),
                vec![item.clone(), right_item.clone()],
            )),
        );
        method.signature.generic_params.push(GenericParam {
            owner: method_id.into(),
            position: 0,
        });
        method.signature.params.push(Param {
            name: "other".into(),
            ty: right.clone(),
            mutable: false,
        });
        method.signature.bounds.push(bound(
            right.clone(),
            if paired == "zip" {
                nominal(fixture.iterable.clone(), vec![])
            } else {
                fixture.iterable(item.clone(), None)
            },
        ));
        let (mut assumptions, mut requirements) = fixture.source(left, item, left_cursor);
        let (right_bounds, right_calls) = fixture.source(right, right_item, right_cursor);
        assumptions.extend(right_bounds);
        requirements.extend(right_calls);
        let lowered = fixture.lower(DefaultTemplateSpec {
            method: &method,
            template: template.clone(),
            arguments: &arguments,
            assumptions: &assumptions,
            requirements: &requirements,
            concrete_result: None,
        });
        let p = |index| parameter(template.clone(), index);
        let (right_item, left_cursor, right_cursor) = if paired == "zip" {
            (3, 4, 5)
        } else {
            (1, 3, 4)
        };
        let (mut expected_bounds, mut expected_calls) = fixture.source(p(0), p(1), p(left_cursor));
        let (right_bounds, right_calls) = fixture.source(p(2), p(right_item), p(right_cursor));
        expected_bounds.extend(right_bounds);
        expected_bounds.push(bound(
            p(2),
            if paired == "zip" {
                nominal(fixture.iterable.clone(), vec![])
            } else {
                fixture.iterable(p(1), None)
            },
        ));
        expected_calls.extend(right_calls);
        let ScriptExpr::Call {
            callee,
            type_arguments,
            arguments: values,
        } = &lowered.body
        else {
            panic!("ordinary call body")
        };
        assert_eq!(type_arguments, &arguments);
        assert_eq!(
            values,
            &method
                .signature
                .params
                .iter()
                .map(|parameter| ScriptExpr::Name(parameter.name.clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(**callee, ScriptExpr::Definition(template.clone()));
        assert_eq!(
            lowered.template.signature.generic_params.len(),
            arguments.len()
        );
        assert_eq!(lowered.template.signature.params[1].ty, p(2));
        assert_eq!(
            lowered.template.signature.return_type,
            Ty::native_object(nominal(adapter, vec![p(1), p(right_item)]))
        );
        assert_eq!(lowered.requirements, expected_calls);
        assert_bounds(
            &fixture,
            &lowered.template.signature.bounds,
            expected_bounds,
        );
        assert_eq!(lowered.concrete_result, None);
        assert_eq!(
            lowered.binding_signature().result,
            lowered.template.signature.return_type
        );
    }
}

#[test]
fn destination_defaults_keep_only_the_destination_requirement() {
    for (name, protocol, operation) in [
        ("collect", "FromIterator", "from_iter"),
        ("sum", "Sum", "sum"),
        ("product", "Product", "product"),
    ] {
        let fixture = Fixture::new();
        let destination = identity(DefinitionKind::Trait, protocol);
        let template = identity(DefinitionKind::Function, name);
        let method_id = child(fixture.iterable.clone(), DefinitionKind::Method, name);
        let receiver = Ty::self_type(fixture.iterable.clone());
        let item = fixture.projection(&receiver, fixture.item.clone());
        let result = parameter(method_id.clone(), 0);
        let arguments = vec![receiver.clone(), item.clone(), result.clone()];
        let interface = nominal(destination.clone(), vec![item.clone()]);
        let mut method = method(name, receiver.clone(), result.clone());
        method.signature.generic_params.push(GenericParam {
            owner: method_id.into(),
            position: 0,
        });
        method
            .signature
            .bounds
            .push(bound(result.clone(), interface.clone()));
        let assumptions = vec![bound(receiver.clone(), fixture.iterable(item, None))];
        let requirements = vec![fixture.call(result, interface, operation, vec![receiver])];
        let lowered = fixture.lower(DefaultTemplateSpec {
            method: &method,
            template: template.clone(),
            arguments: &arguments,
            assumptions: &assumptions,
            requirements: &requirements,
            concrete_result: None,
        });
        let p = |index| parameter(template.clone(), index);
        let ScriptExpr::Call {
            callee,
            type_arguments,
            arguments: values,
        } = &lowered.body
        else {
            panic!("ordinary call body")
        };
        assert_eq!(type_arguments, &arguments);
        assert_eq!(
            values,
            &method
                .signature
                .params
                .iter()
                .map(|parameter| ScriptExpr::Name(parameter.name.clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(**callee, ScriptExpr::Definition(template.clone()));
        assert_eq!(lowered.template.signature.generic_params.len(), 3);
        assert_eq!(lowered.template.signature.return_type, p(2));
        assert_eq!(
            lowered.requirements,
            vec![fixture.call(
                p(2),
                nominal(destination.clone(), vec![p(1)]),
                operation,
                vec![p(0)]
            )]
        );
        assert_bounds(
            &fixture,
            &lowered.template.signature.bounds,
            vec![
                bound(p(0), fixture.iterable(p(1), None)),
                bound(p(2), nominal(destination, vec![p(1)])),
            ],
        );
    }
}

#[test]
fn ordinary_assumptions_preserve_symbolic_outputs_without_recursive_equalities() {
    let fixture = Fixture::new();
    let owner = identity(DefinitionKind::Trait, "Source");
    let output = child(owner.clone(), DefinitionKind::AssociatedType, "Output");
    let unbounded = child(owner.clone(), DefinitionKind::AssociatedType, "Unbounded");
    let method_id = child(owner.clone(), DefinitionKind::Method, "get");
    let template = identity(DefinitionKind::Function, "source_get");
    let receiver = Ty::self_type(owner.clone());
    let item = parameter(owner.clone(), 0);
    let extra = parameter(method_id.clone(), 0);
    let output_ty = projection(
        receiver.clone(),
        nominal(owner.clone(), vec![item.clone()]),
        output.clone(),
        vec![],
    );
    let mut method = method(
        "get",
        receiver.clone(),
        Ty::tuple(vec![output_ty, extra.clone()]),
    );
    method.signature.generic_params.push(GenericParam {
        owner: method_id.into(),
        position: 0,
    });
    let trait_bound = bound(item.clone(), nominal(fixture.iterable.clone(), vec![]));
    let declaration = TraitDef {
        name: "Source".into(),
        generic_params: vec![GenericParam {
            owner: (&owner).into(),
            position: 0,
        }],
        bounds: vec![trait_bound.clone()],
        methods: vec![method.clone()],
        supertraits: vec![nominal(fixture.iterable.clone(), vec![])],
        associated_consts: vec![],
        conversion_adapter: None,
        associated_types: vec![
            AssociatedTypeDef {
                declaration: output.clone(),
                generic_params: vec![],
                parameter_bounds: vec![],
                bounds: vec![fixture.iterable(item.clone(), None)],
            },
            AssociatedTypeDef {
                declaration: unbounded,
                generic_params: vec![],
                parameter_bounds: vec![],
                bounds: vec![],
            },
        ],
    };
    let assumptions = trait_default_assumptions(owner.clone(), &declaration);
    assert_eq!(assumptions.len(), 3);
    assert_eq!(assumptions[0], trait_bound);
    assert_eq!(
        assumptions[2],
        bound(receiver.clone(), nominal(owner.clone(), vec![item.clone()]))
    );
    let lowered = fixture.lower(DefaultTemplateSpec {
        method: &method,
        template: template.clone(),
        arguments: &[receiver, item, extra],
        assumptions: &assumptions,
        requirements: &[],
        concrete_result: None,
    });
    let p = |index| parameter(template.clone(), index);
    let output = projection(p(0), nominal(owner.clone(), vec![p(1)]), output, vec![]);
    assert_eq!(
        lowered.template.signature.return_type,
        Ty::tuple(vec![output.clone(), p(2)])
    );
    assert_bounds(
        &fixture,
        &lowered.template.signature.bounds,
        vec![
            bound(p(1), nominal(fixture.iterable.clone(), vec![])),
            bound(output, fixture.iterable(p(1), None)),
            bound(p(0), nominal(owner, vec![p(1)])),
        ],
    );
}

#[test]
fn nested_projection_keys_are_order_independent_and_keep_application_arguments() {
    let fixture = Fixture::new();
    let template = identity(DefinitionKind::Function, "nested");
    let receiver = Ty::self_type(fixture.iterable.clone());
    let inner = fixture.projection(&receiver, fixture.item.clone());
    let middle = fixture.projection(&inner, fixture.item.clone());
    let outer = fixture.projection(&middle, fixture.iter.clone());
    let applied = projection(
        receiver.clone(),
        nominal(fixture.iterable.clone(), vec![inner.clone()]),
        fixture.iter.clone(),
        vec![middle.clone()],
    );
    let unlifted = projection(
        receiver.clone(),
        nominal(fixture.iterable.clone(), vec![inner.clone()]),
        fixture.iter.clone(),
        vec![Ty::builtin(BuiltinType::Bool)],
    );
    let method = method(
        "nested",
        receiver.clone(),
        Ty::tuple(vec![outer.clone(), applied.clone(), unlifted.clone()]),
    );
    let arguments = vec![outer, applied, middle, inner, receiver];
    let lowered = fixture.lower(DefaultTemplateSpec {
        method: &method,
        template: template.clone(),
        arguments: &arguments,
        assumptions: &[],
        requirements: &[],
        concrete_result: None,
    });
    let p = |index| parameter(template.clone(), index);
    let ScriptExpr::Call {
        callee,
        type_arguments,
        arguments: values,
    } = &lowered.body
    else {
        panic!("ordinary call body")
    };
    assert_eq!(type_arguments, &arguments);
    assert_eq!(
        values,
        &method
            .signature
            .params
            .iter()
            .map(|parameter| ScriptExpr::Name(parameter.name.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(**callee, ScriptExpr::Definition(template.clone()));
    assert_eq!(
        lowered.template.signature.return_type,
        Ty::tuple(vec![
            p(0),
            p(1),
            projection(
                p(4),
                nominal(fixture.iterable.clone(), vec![p(3)]),
                fixture.iter.clone(),
                vec![Ty::builtin(BuiltinType::Bool)]
            )
        ])
    );
}

#[test]
fn projection_keys_distinguish_interface_and_member_arguments() {
    let fixture = Fixture::new();
    let template = identity(DefinitionKind::Function, "applied_outputs");
    let family = identity(DefinitionKind::Trait, "Family");
    let output = child(family.clone(), DefinitionKind::AssociatedType, "Output");
    let receiver = Ty::self_type(family.clone());
    let integer = Ty::builtin(BuiltinType::I32);
    let boolean = Ty::builtin(BuiltinType::Bool);
    let mut arguments = vec![receiver.clone()];
    for (interface_argument, member_argument) in [
        (integer.clone(), integer.clone()),
        (boolean.clone(), integer),
        (boolean.clone(), boolean),
    ] {
        arguments.push(projection(
            receiver.clone(),
            nominal(family.clone(), vec![interface_argument]),
            output.clone(),
            vec![member_argument],
        ));
    }
    let method = method(
        "applied_outputs",
        receiver,
        Ty::tuple(arguments[1..].to_vec()),
    );
    let lowered = fixture.lower(DefaultTemplateSpec {
        method: &method,
        template: template.clone(),
        arguments: &arguments,
        assumptions: &[],
        requirements: &[],
        concrete_result: None,
    });
    let ScriptExpr::Call {
        callee,
        type_arguments,
        arguments: values,
    } = &lowered.body
    else {
        panic!("ordinary call body")
    };
    assert_eq!(type_arguments, &arguments);
    assert_eq!(
        values,
        &method
            .signature
            .params
            .iter()
            .map(|parameter| ScriptExpr::Name(parameter.name.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(**callee, ScriptExpr::Definition(template.clone()));
    assert_eq!(
        lowered.template.signature.return_type,
        Ty::tuple(
            (1..4)
                .map(|position| parameter(template.clone(), position))
                .collect()
        )
    );
}

#[test]
fn duplicate_lifts_including_refined_and_normalized_projection_aliases_are_rejected() {
    let fixture = Fixture::new();
    let template = identity(DefinitionKind::Function, "duplicates");
    let receiver = Ty::self_type(fixture.iterable.clone());
    let item = fixture.projection(&receiver, fixture.item.clone());
    let cursor = fixture.projection(&receiver, fixture.iter.clone());
    let refined_cursor = projection(
        receiver.clone(),
        fixture.iterable(item.clone(), None),
        fixture.iter.clone(),
        vec![],
    );
    let method = method("duplicates", receiver.clone(), item.clone());
    let nested = fixture.projection(&item, fixture.iter.clone());
    let already_normalized =
        fixture.projection(&parameter(template.clone(), 1), fixture.iter.clone());
    for arguments in [
        vec![receiver.clone(), receiver.clone()],
        vec![
            parameter(fixture.iterable.clone(), 0),
            parameter(fixture.iterable.clone(), 0),
        ],
        vec![receiver.clone(), cursor.clone(), cursor.clone()],
        vec![receiver.clone(), item.clone(), cursor, refined_cursor],
        vec![receiver, item, nested, already_normalized],
        vec![Ty::builtin(BuiltinType::Bool)],
    ] {
        assert!(
            lower_default(
                DefaultTemplateSpec {
                    method: &method,
                    template: template.clone(),
                    arguments: &arguments,
                    assumptions: &[],
                    requirements: &[],
                    concrete_result: None,
                },
                &Default::default()
            )
            .is_err()
        );
    }
}

#[test]
fn lowering_rejects_non_function_template_identity() {
    let fixture = Fixture::new();
    let receiver = Ty::self_type(fixture.iterable.clone());
    let method = method("scoped", receiver.clone(), receiver.clone());
    assert!(
        lower_default(
            DefaultTemplateSpec {
                method: &method,
                template: fixture.iterable.clone(),
                arguments: slice::from_ref(&receiver),
                assumptions: &[],
                requirements: &[],
                concrete_result: None,
            },
            &Default::default()
        )
        .unwrap_err()
        .0
        .contains("template identity must name a function")
    );
}

#[test]
fn lowering_is_bounded_and_cancellable() {
    let fixture = Fixture::new();
    let template = identity(DefinitionKind::Function, "bounded");
    let receiver = Ty::self_type(fixture.iterable.clone());
    let mut method = method("bounded", receiver.clone(), receiver.clone());
    let cancel = CancellationToken::default();
    cancel.cancel();
    let error = lower_default(
        DefaultTemplateSpec {
            method: &method,
            template: template.clone(),
            arguments: slice::from_ref(&receiver),
            assumptions: &[],
            requirements: &[],
            concrete_result: None,
        },
        &cancel,
    )
    .unwrap_err();
    assert!(error.0.contains("Cancelled"), "{error}");
    let oversized = vec![receiver.clone(); MAX_TYPE_NODES + 1];
    assert!(
        lower_default(
            DefaultTemplateSpec {
                method: &method,
                template: template.clone(),
                arguments: &oversized,
                assumptions: &[],
                requirements: &[],
                concrete_result: None,
            },
            &Default::default()
        )
        .is_err()
    );
    for _ in 0..=MAX_TYPE_DEPTH {
        method.signature.return_type = Ty::array(Box::new(method.signature.return_type));
    }
    assert!(
        lower_default(
            DefaultTemplateSpec {
                method: &method,
                template,
                arguments: &[receiver],
                assumptions: &[],
                requirements: &[],
                concrete_result: None,
            },
            &Default::default()
        )
        .is_err()
    );
}
