//! C11 host ABI. All execution, validation and publication go through the public SDK.
//! See `include/kagari.h` for caller obligations and ownership.

mod abi;
mod engine;
mod program;
mod provider;
mod runtime;
mod value;

#[cfg(test)]
mod tests {
    use super::{abi, engine, program};

    #[test]
    fn shared_handles_are_thread_safe() {
        fn shared<T: Send + Sync>() {}

        shared::<engine::KagariEngine>();
        shared::<program::KagariSharedProgram>();
        shared::<program::KagariFunc>();
        shared::<abi::KagariBytes>();
        shared::<abi::KagariCancel>();
        shared::<abi::KagariError>();
    }
}
