use super::{check_body, emit, fixture, with_origin};
use crate::compact::{
    verify::VerifyError,
    word::{Opcode, Operands, ResultSlot, encode},
};
use kagari_exec::{
    declarations::{FnDecl, callable::CallableImplementation},
    exec_types::named::{NamedContract, NamedDeclaration},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    visibility::Visibility,
};

#[test]
fn self_tail_requires_a_private_fallthrough_and_the_original_call_origin() {
    let mut program = fixture(
        &[BuiltinType::Bool, BuiltinType::I32],
        &[],
        BuiltinType::I32,
    );
    let body = &mut program.functions[0];
    program.modules[0]
        .contract
        .named_declarations
        .push(NamedDeclaration {
            declaration: body.identity.declaration.clone(),
            visibility: Visibility::Private,
            ambiguous_local_body: None,
            contract: NamedContract::Function(FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Script,
                signature: FnSignatureCore {
                    name: body.identity.declaration.name().unwrap().to_owned(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: ["skip", "value"]
                        .into_iter()
                        .zip(&body.signature.params)
                        .map(|(name, ty)| Param {
                            name: name.to_owned(),
                            ty: ty.clone(),
                            mutable: false,
                        })
                        .collect(),
                    return_type: body.signature.result.clone(),
                },
            }),
        });
    body.max_out_scalars = 2;
    emit(
        body,
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: 1,
        },
    );
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 });
    let call = with_origin(
        body,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 2,
            result: ResultSlot::Scalar(1),
            target: 0,
        },
    );
    let ret = with_origin(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    let verified = check_body(&program, 0).unwrap();
    let [site] = &*verified.self_tail_calls else {
        panic!("missing verified self-tail candidate")
    };
    assert_eq!(
        (site.call_pc, site.return_pc),
        (call as usize, ret as usize)
    );

    // The value on the alternative edge is initialized. Only the ability to
    // enter the return independently changes, not the ordinary call contract.
    program.functions[0].words[0] = encode(
        Opcode::JumpIfTrue,
        Operands::Branch {
            condition: 0,
            offset: i64::from(ret),
        },
    )
    .unwrap()
    .as_words()[0];
    assert!(check_body(&program, 0).unwrap().self_tail_calls.is_empty());

    program.functions[0]
        .debug
        .origins
        .retain(|origin| origin.pc != call);
    assert!(matches!(
        check_body(&program, 0),
        Err(VerifyError::InvalidProduct(
            "missing required instruction origin"
        ))
    ));
}
