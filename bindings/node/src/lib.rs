//! Node-API adapter for the public Kagari SDK.
#![cfg_attr(
    test,
    expect(
        dead_code,
        reason = "napi-derive omits addon registration in the Rust test harness"
    )
)]
mod actor;
mod engine;
mod host;
mod tasks;
mod values;
mod worker;

use kagari::{
    Error as SdkError, ExecutionError,
    advanced::{CancellationToken, ReflectionAccessError},
};
use napi::{Error, bindgen_prelude::External};
use napi_derive::napi;

fn error(message: impl Into<String>) -> Error {
    Error::from_reason(message.into())
}

fn fault(e: ExecutionError) -> Error {
    error(format!("Trap:{:?}:{}:{e}", e.kind(), e.code()))
}

fn sdk(e: SdkError) -> Error {
    match e {
        SdkError::Execution(e) => fault(*e),
        SdkError::Reflection(e) => match *e {
            ReflectionAccessError::Fault(e) => fault(e),
            ReflectionAccessError::Unsupported => error(format!("Unsupported:{e}")),
            e => error(format!("Bind:{e}")),
        },
        _ if e.is_cancelled() => error(format!("Cancelled:{e}")),
        SdkError::Bind(_) => error(format!("Bind:{e}")),
        SdkError::UpdateConflict => error(format!("UpdateConflict:{e}")),
        _ => error(format!("Kagari:{e}")),
    }
}

#[napi(catch_unwind)]
fn capabilities() -> Vec<&'static str> {
    [
        ("source", cfg!(feature = "source")),
        ("stdlib", cfg!(feature = "stdlib")),
        ("jit", cfg!(feature = "jit")),
        ("cancellation", cfg!(feature = "cancellation")),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.then_some(k))
    .collect()
}

#[napi(catch_unwind)]
fn token() -> External<CancellationToken> {
    External::new(CancellationToken::default())
}

#[napi(catch_unwind)]
fn cancel(token: &External<CancellationToken>) {
    token.cancel();
}

#[napi(catch_unwind)]
fn is_cancelled(token: &External<CancellationToken>) -> bool {
    token.check().is_err()
}
