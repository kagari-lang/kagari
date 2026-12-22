use crate::protocol::{OwnedResult, WebError};
use kagari_runtime::compact::{EntryValue, Runtime};
use kagari_types::{scalar::BuiltinType, ty::TyKind};

pub(super) fn owned(value: &EntryValue, runtime: &Runtime) -> Result<OwnedResult, WebError> {
    let invalid = || WebError::new("WEB_RESULT_ROOT", "invalid result representation");
    macro_rules! number {
        ($ty:ty, $tag:ident) => {
            value.scalar::<$ty>().map(|number| OwnedResult::$tag {
                value: number.to_string(),
            })
        };
    }
    let kind = match value.ty().kind() {
        TyKind::Builtin(builtin) => {
            return match builtin {
                BuiltinType::Never => None,
                BuiltinType::Unit => value.scalar::<()>().map(|()| OwnedResult::Unit),
                BuiltinType::Bool => value
                    .scalar::<bool>()
                    .map(|value| OwnedResult::Bool { value }),
                BuiltinType::Char => value
                    .scalar::<char>()
                    .map(|_| OwnedResult::Opaque { kind: "char" }),
                // Protocol v1 transports narrow integers through the wider tags.
                BuiltinType::I8 => number!(i8, I32),
                BuiltinType::I16 => number!(i16, I32),
                BuiltinType::I32 => number!(i32, I32),
                BuiltinType::I64 => number!(i64, I64),
                BuiltinType::U8 => number!(u8, I64),
                BuiltinType::U16 => number!(u16, I64),
                BuiltinType::U32 => number!(u32, I64),
                BuiltinType::U64 => number!(u64, U64),
                BuiltinType::F32 => number!(f32, F32),
                BuiltinType::F64 => number!(f64, F64),
                BuiltinType::String => {
                    let root = value.string_root().ok_or_else(invalid)?;
                    let text = runtime
                        .string(&root)
                        .map_err(|error| WebError::execution(&error))?;
                    Some(OwnedResult::string(text))
                }
            }
            .ok_or_else(invalid);
        }
        TyKind::Tuple(_) => "tuple",
        TyKind::Range(..) => "range",
        TyKind::Array(_) => "array",
        TyKind::Enum(_) => "enum",
        TyKind::Struct(_) => "struct",
        TyKind::ValueStruct(_) => "value_struct",
        TyKind::NativeObject(_) => "gc_handle",
        TyKind::Trait(_) => "interface",
        TyKind::Function { .. } => "closure",
        TyKind::Host(_) => "host_root",
        _ => return Err(invalid()),
    };
    Ok(OwnedResult::Opaque { kind })
}
