use kagari::{Program, ValType, Value};
use napi::{
    Result,
    bindgen_prelude::{BigInt, Either5, External, ExternalRef},
};
use napi_derive::napi;
use parking_lot::Mutex;

use crate::{error, host::Object, sdk};

#[napi(object, object_to_js = false)]
pub struct Spec {
    pub kind: String,
    pub path: Option<String>,
    pub params: Option<Vec<String>>,
    pub ret: Option<String>,
}

impl Spec {
    pub(crate) fn provider(&self) -> Result<ValType> {
        if let ("callback", Some(params), Some(ret)) = (self.kind.as_str(), &self.params, &self.ret)
        {
            let params = params
                .iter()
                .map(|t| builtin(t))
                .collect::<Result<Vec<_>>>()?;
            return ValType::callback(&params, &builtin(ret)?)
                .ok_or_else(|| error("unsupported callback"));
        }
        builtin(&self.kind)
    }

    pub(crate) fn resolve(&self, program: &Program, actual: &ValType) -> Result<ValType> {
        let expected = match (self.kind.as_str(), &self.path) {
            ("struct", Some(path)) => ValType::Struct(
                program
                    .public_type(path, &[])
                    .map_err(|e| error(format!("Bind:{e}")))?
                    .ty,
            ),
            ("hostObj", Some(path)) => ValType::Host(
                program
                    .dynamic_host_type::<Object>(path)
                    .map_err(sdk)?
                    .ty()
                    .clone(),
            ),
            ("root", _) if matches!(actual, ValType::Array(_) | ValType::Struct(_)) => {
                actual.clone()
            }
            ("struct" | "hostObj", None) if self.kind == tag(actual) => actual.clone(),
            ("callback", _) if self.params.is_none() && matches!(actual, ValType::Callback(_)) => {
                actual.clone()
            }
            _ => self.provider().map_err(|_| {
                error(format!(
                    "Bind:expected {}, found {}",
                    self.kind,
                    tag(actual)
                ))
            })?,
        };
        Ok(expected)
    }
}

fn builtin(name: &str) -> Result<ValType> {
    Ok(match name {
        "unit" => ValType::Unit,
        "bool" => ValType::Bool,
        "char" => ValType::Char,
        "string" | "bytes" => ValType::String,
        "i8" => ValType::I8,
        "i16" => ValType::I16,
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "u8" => ValType::U8,
        "u16" => ValType::U16,
        "u32" => ValType::U32,
        "u64" => ValType::U64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        _ => return Err(error(format!("expected built-in descriptor, got {name}"))),
    })
}

pub(crate) fn tag(t: &ValType) -> String {
    match t {
        ValType::Array(_) => "root".into(),
        ValType::Host(_) => "hostObj".into(),
        ValType::Struct(_) => "struct".into(),
        ValType::Callback(_) => "callback".into(),
        _ => format!("{t:?}").to_ascii_lowercase(),
    }
}

pub(crate) struct Lease(Mutex<Option<Value>>);

impl Lease {
    pub(crate) fn get(&self) -> Result<Value> {
        self.0.lock().clone().ok_or_else(|| error("root closed"))
    }
}

#[napi(catch_unwind)]
fn release_root(root: &External<Lease>) {
    root.0.lock().take();
}

// Each argument owns a distinct ExternalRef, even for f(root, root). Move
// the clone into the call so JS GC never delays release of temporary leases.
#[napi(catch_unwind)]
fn clone_root(root: &External<Lease>) -> Result<External<Option<Value>>> {
    Ok(External::new(Some(root.get()?)))
}

#[napi(object, object_to_js = false)]
pub struct Input {
    pub kind: String,
    pub number: Option<f64>,
    pub big: Option<BigInt>,
    pub text: Option<String>,
    pub flag: Option<bool>,
    pub root: Option<ExternalRef<Option<Value>>>,
}

impl Input {
    pub(crate) fn value(self) -> Result<Value> {
        let invalid = || error(format!("invalid {} value", self.kind));
        let n = self.number.unwrap_or(f64::NAN);
        macro_rules! integer {
            ($variant:ident, $ty:ty) => {{
                if n.fract() != 0.0 || n < <$ty>::MIN as f64 || n > <$ty>::MAX as f64 {
                    return Err(invalid());
                }
                Value::$variant(n as $ty)
            }};
        }
        Ok(match self.kind.as_str() {
            "error" => return Err(error(self.text.unwrap_or_default())),
            "unit" => Value::Unit,
            "char" => Value::Char(
                self.text
                    .ok_or_else(invalid)?
                    .parse()
                    .map_err(|_| invalid())?,
            ),
            "string" | "bytes" => Value::String(self.text.ok_or_else(invalid)?),
            "bool" => Value::Bool(self.flag.ok_or_else(invalid)?),
            "i8" => integer!(I8, i8),
            "i16" => integer!(I16, i16),
            "i32" => integer!(I32, i32),
            "u8" => integer!(U8, u8),
            "u16" => integer!(U16, u16),
            "u32" => integer!(U32, u32),
            "i64" => {
                let (v, exact) = self.big.ok_or_else(invalid)?.get_i64();
                if !exact {
                    return Err(invalid());
                }
                Value::I64(v)
            }
            "u64" => {
                let (negative, v, exact) = self.big.ok_or_else(invalid)?.get_u64();
                if negative || !exact {
                    return Err(invalid());
                }
                Value::U64(v)
            }
            "f32" if self.number.is_some() && (!n.is_finite() || (n as f32).is_finite()) => {
                Value::F32(n as f32)
            }
            "f64" if self.number.is_some() => Value::F64(n),
            "root" | "struct" | "hostObj" | "callback" => {
                self.root.ok_or_else(invalid)?.take().ok_or_else(invalid)?
            }
            _ => return Err(invalid()),
        })
    }
}

pub(crate) fn args(values: Vec<Input>) -> Result<Vec<Value>> {
    values.into_iter().map(Input::value).collect()
}

type Payload = Either5<bool, f64, BigInt, String, External<Lease>>;

#[napi(object, object_from_js = false)]
pub struct Output {
    pub kind: String,
    pub value: Option<Payload>,
}

impl From<Value> for Output {
    fn from(value: Value) -> Self {
        let kind = tag(&value.ty());
        let value = match value {
            Value::Unit => None,
            Value::Bool(v) => Some(Payload::A(v)),
            Value::I8(v) => Some(Payload::B(v.into())),
            Value::I16(v) => Some(Payload::B(v.into())),
            Value::I32(v) => Some(Payload::B(v.into())),
            Value::I64(v) => Some(Payload::C(v.into())),
            Value::U8(v) => Some(Payload::B(v.into())),
            Value::U16(v) => Some(Payload::B(v.into())),
            Value::U32(v) => Some(Payload::B(v.into())),
            Value::U64(v) => Some(Payload::C(v.into())),
            Value::F32(v) => Some(Payload::B(v.into())),
            Value::F64(v) => Some(Payload::B(v)),
            Value::Char(v) => Some(Payload::D(v.to_string())),
            Value::String(v) => Some(Payload::D(v)),
            root => Some(Payload::E(External::new(Lease(Mutex::new(Some(root)))))),
        };
        Self { kind, value }
    }
}
