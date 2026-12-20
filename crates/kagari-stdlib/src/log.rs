//! Per-installation structured events. Sinks receive owned data and no heap handles.
use kagari_runtime::native::bundled::{NativeModule, NativeResult};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    fn decode(code: u8) -> Option<Self> {
        [
            Self::Trace,
            Self::Debug,
            Self::Info,
            Self::Warn,
            Self::Error,
        ]
        .get(usize::from(code))
        .copied()
    }
}

#[derive(Debug, PartialEq)]
pub enum Value {
    Text(String),
    Int(i64),
    Uint(u64),
    Float(f64),
    Flag(bool),
}

/// Keys can repeat. Fields retain the exact order supplied by the script.
#[derive(Debug, PartialEq)]
pub struct Event {
    pub level: Level,
    pub target: String,
    pub message: String,
    pub fields: Vec<(String, Value)>,
}

/// A host-owned filter and destination. Return false from `write` to reject an event.
pub trait Sink: Send + Sync {
    fn enabled(&self, _level: Level, _target: &str) -> bool {
        true
    }

    fn write(&self, event: Event) -> bool;
}

type Field = (String, u8, String, u64);

fn decode((key, kind, text, bits): Field) -> Option<(String, Value)> {
    let value = match kind {
        0 => Value::Text(text),
        1 => Value::Int(bits as i64),
        2 => Value::Uint(bits),
        3 => Value::Float(f64::from_bits(bits)),
        4 if bits < 2 => Value::Flag(bits == 1),
        _ => return None,
    };
    Some((key, value))
}

pub(crate) fn register(module: &mut NativeModule, sink: Option<Arc<dyn Sink>>) -> NativeResult<()> {
    // Offline declaration sealing has no live sink. Installation checks it
    // before linking the same signatures to a running Engine.
    let filter = sink.clone();
    module.callback("accepts", move |code: u8, target: &str| {
        filter
            .as_ref()
            .zip(Level::decode(code))
            .is_some_and(|(sink, level)| sink.enabled(level, target))
    })?;
    module.callback(
        "deliver",
        move |code: u8, target: String, message: String, data: Vec<Field>| {
            let Some((sink, level)) = sink.as_ref().zip(Level::decode(code)) else {
                return false;
            };
            let mut fields = Vec::new();
            if fields.try_reserve_exact(data.len()).is_err() {
                return false;
            }
            for item in data {
                let Some(field) = decode(item) else {
                    return false;
                };
                fields.push(field);
            }
            sink.write(Event {
                level,
                target,
                message,
                fields,
            })
        },
    )
}
