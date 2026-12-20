//! P3 import references retain their installed callback selection. A new
//! provider must prove the actual stable target, even with no supplied code.

use super::*;
use crate::{
    code::{
        Bindings,
        tests::{add_body, emit, empty_product, verify},
    },
    native::binding::{NativeFault, NativeFn, typed},
    vm::native::NativeCtx,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::{
    evidence::Target,
    program::contract::BodyRole,
    word::{Opcode, Operands},
};
use kagari_exec::{
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    ids::FunctionRef,
    native_import::binding_id,
};
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    language::operation::NativeCallableRequirement,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::ptr;

struct Probe;

impl NativeFn for Probe {
    type Args = ();
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        unreachable!("admission never executes providers")
    }
}

fn provider(
    bindings: &mut NativeBindings,
    owner: &ModuleIdentity,
    name: &str,
    expected: (Target, Signature),
    supplied: CompactTarget,
) -> Native {
    let declaration = binding_id(owner, name).unwrap();
    let interface = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Trait, "Probe", 0)
        .unwrap();
    let result = Ty::builtin(BuiltinType::I32);
    let contract = NativeDeclaration {
        function: FnDecl {
            signature: FnSignatureCore {
                name: name.to_owned(),
                params: vec![],
                generic_params: vec![],
                bounds: vec![],
                return_type: result.clone(),
            },
            implementation: CallableImplementation::Native(declaration.clone()),
            host_policy: None,
            method_policy: Default::default(),
        },
        declaration: declaration.clone(),
        callable_requirements: vec![NativeCallableRequirement {
            receiver: Ty::builtin(BuiltinType::Unit),
            member: interface.child(DefinitionKind::Method, "step", 0).unwrap(),
            interface: NominalTy {
                declaration: interface,
                arguments: vec![],
                associated_types: Default::default(),
            },
            arguments: vec![],
        }],
        concrete_result: None,
    };
    bindings
        .bind_operation(contract, typed::<Probe>().with_callbacks(vec![expected]))
        .unwrap();
    Native {
        instance: ConcreteFunctionIdentity {
            declaration,
            arguments: vec![],
            generated: None,
        },
        access: Visibility::Private,
        signature: Signature {
            params: vec![],
            result,
        },
        receiver_access: None,
        result_adapter: None,
        callbacks: vec![supplied],
    }
}

#[test]
fn references_reuse_calls_and_new_callbacks_follow_remapped_script_slots() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("patch-native");
    for name in ["decoy", "expected", "local"] {
        let i = add_body(&mut program, name, Ty::builtin(BuiltinType::Unit));
        emit(
            &mut program.functions[i],
            Opcode::ReturnUnit,
            Operands::None,
        );
    }
    program.functions[2].role = BodyRole::Helper;
    let local = &program.functions[2];
    let helper = (
        Target::Script(local.identity.clone()),
        local.signature.clone(),
    );
    let owner = &program.modules[0].identity;
    let callback = &program.functions[1];
    let expected = (
        Target::Script(callback.identity.clone()),
        callback.signature.clone(),
    );
    let mut bindings = NativeBindings::default();
    let mut old = provider(
        &mut bindings,
        owner,
        "old",
        helper.clone(),
        CompactTarget::Function(FunctionRef::new(2)),
    );
    let new = provider(
        &mut bindings,
        owner,
        "new",
        expected,
        CompactTarget::Function(FunctionRef::new(0)),
    );
    program.modules[0].native_imports.push(old.clone());
    let base = StagedProgram::link_with_bindings(
        verify(program),
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();

    let mut patch = empty_product("patch-native");
    old.callbacks.clear();
    patch.modules[0].native_imports = vec![old, new];
    let slots = [Some(FunctionRef::new(1)), Some(FunctionRef::new(0))];
    let prepare = |patch: &CompactProgram| {
        let interfaces = InterfaceLink::patch(&patch.modules, &[vec![]], &base, &slots, &cancel)?;
        let packed = PackedEnums::default();
        let targets = NativeTargets::new(
            patch,
            &slots,
            &interfaces,
            &base.image.code.descriptors.aggregates,
            &packed,
            &cancel,
        )?;
        AdmittedNatives::patch(patch, &base, &targets, &cancel)
    };
    let linked = prepare(&patch).unwrap();
    assert!(matches!(
        linked.imports[0].as_ref(),
        [NativeAdmission::Ordinary(0), NativeAdmission::Ordinary(1)]
    ));
    assert_eq!(linked.slots.by_import.size(), 2);
    assert_eq!(linked.dispatch.calls.len(), 2);
    assert_eq!(base.reload.native_slots.by_import.size(), 1);
    assert_eq!(base.image.natives.calls.len(), 1);
    assert!(ptr::eq(linked.dispatch.get(0), base.image.natives.get(0)));
    assert!(Arc::ptr_eq(
        &linked.dispatch.storage,
        &base.image.natives.storage
    ));
    assert!(!linked.dispatch.has_buffer());
    let call = linked.dispatch.get(1);
    assert!(matches!(
        call.selected.as_ref(),
        [(InterfaceTarget::Script(ClosureTarget::Named(slot)), None)] if *slot == FunctionRef::new(1)
    ));
    let [(InterfaceTarget::Script(ClosureTarget::Exact(index)), Some(unit))] =
        linked.dispatch.get(0).selected.as_ref()
    else {
        panic!("inherited helper must keep its defining unit");
    };
    assert_eq!(
        Target::Script(
            unit.body(*index)
                .unwrap()
                .symbols
                .version
                .function
                .as_ref()
                .clone()
        ),
        helper.0
    );

    patch.modules[0].native_imports[1].callbacks[0] = CompactTarget::Function(FunctionRef::new(1));
    assert!(matches!(prepare(&patch),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch })
            if declaration == patch.modules[0].native_imports[1].instance.declaration));
}
