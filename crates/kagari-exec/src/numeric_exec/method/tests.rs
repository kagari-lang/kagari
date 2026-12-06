use super::*;
use kagari_types::ty::NominalTy;

#[test]
fn numeric_contracts_preserve_width_sign_and_compound_results() {
    let declaration = binding::option_declaration().clone();
    for (receiver, signed) in [
        (BuiltinType::U8, BuiltinType::I8),
        (BuiltinType::U16, BuiltinType::I16),
        (BuiltinType::U32, BuiltinType::I32),
        (BuiltinType::U64, BuiltinType::I64),
    ] {
        let offset =
            IntegerMethodContract::new(IntegerMethod::WrappingAddSigned, receiver).unwrap();
        assert_eq!(offset.parameters(), [receiver, signed]);
        assert_eq!(offset.result(), Some(Ty::builtin(receiver)));
        assert!(IntegerMethodContract::new(IntegerMethod::WrappingAddSigned, signed).is_none());
        for ty in [receiver, signed] {
            let rotate = IntegerMethodContract::new(IntegerMethod::RotateLeft, ty).unwrap();
            assert_eq!(rotate.parameters(), [ty, BuiltinType::U32]);
            assert_eq!(rotate.result(), Some(Ty::builtin(ty)));
            let checked = IntegerMethodContract::new(IntegerMethod::CheckedAdd, ty).unwrap();
            assert_eq!(
                checked.result(),
                Some(Ty::enumeration(NominalTy {
                    declaration: declaration.clone(),
                    arguments: vec![Ty::builtin(ty)],
                    associated_types: Default::default(),
                }))
            );
            let overflowing =
                IntegerMethodContract::new(IntegerMethod::OverflowingMul, ty).unwrap();
            assert_eq!(
                overflowing.result(),
                Some(Ty::tuple(vec![
                    Ty::builtin(ty),
                    Ty::builtin(BuiltinType::Bool)
                ]))
            );
        }
    }
    for receiver in [
        BuiltinType::Never,
        BuiltinType::Unit,
        BuiltinType::Bool,
        BuiltinType::F32,
        BuiltinType::F64,
        BuiltinType::String,
    ] {
        assert!(IntegerMethodContract::new(IntegerMethod::WrappingAdd, receiver).is_none());
    }
}
